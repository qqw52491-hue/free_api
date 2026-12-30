//! A single regeneration under the original turn's deadline. Never execute
//! tag contents. Only a fresh, fully valid JSON decision can create a Work.
use super::*;

#[derive(Debug, PartialEq)]
struct Target {
    workspace: work::Workspace,
    project_id: Option<String>,
}

impl Target {
    fn of(request: &work::Request) -> Option<Self> {
        let work::Request::Start {
            goal,
            workspace,
            project_id,
            ..
        } = request
        else {
            return None;
        };
        if goal.trim().is_empty() {
            return None;
        }
        match (workspace, project_id) {
            (work::Workspace::Private, None) => {}
            (work::Workspace::Project, Some(id)) if !id.trim().is_empty() => {}
            _ => return None,
        }
        Some(Self {
            workspace: *workspace,
            project_id: project_id.clone(),
        })
    }

    /// The upstream sometimes changes format *after* a successful projects
    /// lookup. Recognize only a single complete work.start frame. Keep its
    /// destination as a restriction on a new decision, discard all arguments.
    /// Other variants, partial and mixed frames get a chat-only retry.
    fn from_frame(raw: &str) -> Option<Self> {
        let fields = raw
            .trim()
            .strip_prefix("<｜DSML｜ calls>")?
            .strip_suffix("</｜DSML｜ calls>")?
            .trim()
            .strip_prefix(r#"<｜DSML｜ invoke name="work">"#)?
            .strip_suffix("</｜DSML｜ invoke>")?
            .trim()
            .strip_prefix(r#"<｜DSML｜ parameter name="params" string="false">"#)?
            .strip_suffix("</｜DSML｜ parameter>")?;
        #[derive(Deserialize)]
        struct Frame {
            #[serde(flatten)]
            request: work::Request,
            #[serde(rename = "answer")]
            _answer: Option<String>,
        }
        let proposal = serde_json::from_str::<Frame>(fields).ok()?;
        Self::of(&proposal.request)
    }
}

pub(super) async fn once(
    problem: Problem,
    result: &llm::StreamResult,
    config: &ModelConfig,
    effort: &str,
    messages: &mut Vec<Value>,
) -> Result<Decision, String> {
    let target = match problem {
        Problem::Dsml if result.finish_reason.as_deref() == Some("stop") => {
            Target::from_frame(&result.full_response)
        }
        _ => None,
    };
    let correction = if target.is_some() {
        r#"上一条输出了 DSML 标签，没有执行。仅根据用户的 current 和已有查询结果，重新判断是否要新建后台任务。若确实要做，在正文写一个完整 JSON 对象 {"tool":"work","params":{"action":"start","goal":"完整任务","title":"简短标题"}}，项目任务还需要 workspace 为 project 和准确的 project_id。否则只写 {"reply":"给用户的正文"}。不允许其他操作，不要输出任何工具标签。"#.to_string()
    } else {
        let reason = match problem {
            Problem::Empty => {
                let empty = if result.full_response.trim().is_empty() {
                    "{}"
                } else {
                    &result.full_response
                };
                messages.push(json!({"role":"assistant","content":empty}));
                "上一条回复为空。"
            }
            Problem::Dsml => "上一条返回了工具标签，未执行。不要再输出 DSML。",
            Problem::InvalidEnvelope => "上一条 JSON 无法解析，未执行。请正确转义引号和换行。",
        };
        format!(
            r#"{reason}请根据 current 和已有资料，只补一条 {{"reply":"给用户的正文"}}。这次不能调用工具，没有提交后台操作，不能声称已派发或承诺稍后执行。"#
        )
    };
    messages.push(json!({"role":"user","content":correction}));
    let retry = generate(config, messages, effort).await?;
    match decode(&retry.full_response, retry.finish_reason.as_deref())? {
        Output::Text(text) => Ok(Decision::Text(text)),
        Output::Retry(Problem::Empty) => {
            Err("聊天模型连续两次没有返回正文，本轮没有提交后台操作。".into())
        }
        Output::Retry(_) => Err("聊天模型没有按要求返回正文，本轮没有提交后台操作。".into()),
        Output::Tool(mut call) if target.is_some() && call.tool == "work" => {
            let (request, answer) = parse_work(&mut call.params)?;
            if answer.based_on.is_some() || Target::of(&request) != target {
                return Err("补正后的操作或目标项目不一致，本轮没有提交后台操作。".into());
            }
            Ok(Decision::Work(request, answer))
        }
        Output::Tool(_) => Err("补充正文时模型返回了工具请求，本轮没有提交后台操作。".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_single_complete_start_can_be_reconsidered() {
        let frame = r#"<｜DSML｜ calls>
<｜DSML｜ invoke name="work">
<｜DSML｜ parameter name="params" string="false">{"action":"start","goal":"读文件","workspace":"project","project_id":"A"}</｜DSML｜ parameter>
</｜DSML｜ invoke>
</｜DSML｜ calls>"#;
        let target = Target::from_frame(frame).unwrap();
        assert_eq!(target.project_id.as_deref(), Some("A"));
        assert_ne!(
            Target::from_frame(&frame.replace("\"A\"", "\"B\"")),
            Some(target)
        );
        for invalid in [
            format!("{frame}{frame}"),
            format!("示例：{frame}"),
            json!({"reply":frame}).to_string(),
            frame.replace("start", "list"),
            frame.replace("start", "resume"),
            frame.replace("start", "start\",\"action\":\"cancel"),
            frame.replace("name=\"work\"", "name=\"other\""),
            frame.replace("读文件", " "),
            frame.replace("读文件", "读文件\",\"extra\":true,\"x\":\"test"),
            frame.replace("</｜DSML｜ calls>", ""),
            frame.replace("</｜DSML｜ calls>", "</|DSML| function_calls>"),
            frame.replace("</｜DSML｜ parameter>", "</｜DSML｜ parameter><｜DSML｜ parameter name=\"params\" string=\"false\">{}</｜DSML｜ parameter>"),
        ] {
            assert!(Target::from_frame(&invalid).is_none(), "{invalid}");
        }
    }
}
