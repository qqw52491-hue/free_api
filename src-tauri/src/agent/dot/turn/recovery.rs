//! A single regeneration under the original turn's deadline. Never execute
//! tag contents. Only a fresh, fully valid JSON decision can create a Work.
use super::super::handoff::Attempt;
use super::*;

#[derive(Debug, PartialEq)]
pub(super) struct Target {
    workspace: work::Workspace,
    project_id: Option<String>,
    request_id: Option<String>,
    based_on: Option<Attempt>,
}

impl Target {
    pub(super) fn of(request: &work::Request, based_on: Option<&Attempt>) -> Option<Self> {
        let work::Request::Start {
            goal,
            workspace,
            project_id,
            request_id,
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
            request_id: request_id.clone(),
            based_on: based_on.cloned(),
        })
    }

    // Only a destination can survive a malformed proposal. Never execute a
    // request with fields silently removed, or echo the model's note as input.
    pub(super) fn from_noted_start(mut params: Value) -> Result<Self, String> {
        const INVALID: &str =
            "聊天模型给后台操作附加了不支持的 params_note，参数未通过校验。本轮没有提交后台操作。";
        params
            .as_object_mut()
            .and_then(|m| m.remove("params_note"))
            .ok_or(INVALID)?;
        let (request, start) = parse_work(&mut params).map_err(|_| INVALID)?;
        Self::of(&request, start.based_on.as_ref()).ok_or_else(|| INVALID.to_owned())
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
            #[serde(rename = "activity")]
            _activity: Option<super::super::handoff::Activity>,
            #[serde(rename = "model")]
            _model: Option<String>,
        }
        let proposal = serde_json::from_str::<Frame>(fields).ok()?;
        Self::of(&proposal.request, None)
    }
}

pub(super) async fn once(
    problem: Problem,
    result: &llm::StreamResult,
    config: &ModelConfig,
    effort: &str,
    messages: &mut Vec<Value>,
    menu: &super::super::models::Menu,
) -> Result<Decision, String> {
    let first_empty = matches!(problem, Problem::Empty);
    let (target, reason) = match problem {
        Problem::ModelChoice(target) => (
            Some(target),
            "上一次新建未选到允许的模型和档位，未执行。",
        ),
        Problem::StartNote(target) => (
            Some(target),
            "上一条新建任务附带了不支持的 params_note，未执行。不要添加备注字段，任务要求写进 goal。",
        ),
        Problem::Dsml => {
            let target = (result.finish_reason.as_deref() == Some("stop"))
                .then(|| Target::from_frame(&result.full_response))
                .flatten();
            (target, "上一条返回了工具标签，未执行。不要再输出 DSML。")
        }
        Problem::InvalidEnvelope => (None, "上一条 JSON 无法解析，未执行。请正确转义引号和换行。"),
        Problem::Empty => {
            let empty = if result.full_response.trim().is_empty() {
                "{}"
            } else {
                &result.full_response
            };
            messages.push(json!({"role":"assistant","content":empty}));
            (None, "上一条回复为空。")
        }
    };
    let mut correction = if target.is_some() {
        format!(
            r#"{reason}仅根据用户的 current 和已有查询结果，重新判断是否要新建后台任务。若确实要做，在正文写一个完整 JSON 对象 {{"tool":"work","params":{{"action":"start","goal":"完整任务","title":"简短标题"}}}}。按原规则选择 activity，写 HTML 等默认省略，用户明确要求独立 Work 才用 work。项目任务还需要 workspace 为 project 和准确的 project_id。否则只写 {{"reply":"给用户的正文"}}。不允许其他操作，不要输出任何工具标签。"#
        )
    } else {
        format!(
            r#"{reason}请根据 current 和已有资料，只补一条 {{"reply":"给用户的正文"}}。这次不能调用工具，没有提交后台操作，不能声称已派发或承诺稍后执行。"#
        )
    };
    if target.is_some() && menu.enabled() {
        correction.push_str("新建时还要带 params.model，填 available_models 中一个 choices 的键。");
    }
    messages.push(json!({"role":"user","content":correction}));
    let retry = generate(config, messages, effort).await?;
    match decode(&retry.full_response, retry.finish_reason.as_deref())? {
        Output::Text(text) => Ok(Decision::Text(text)),
        Output::Retry(Problem::Empty) if first_empty => {
            Err("聊天模型连续两次没有返回正文，本轮没有提交后台操作。".into())
        }
        Output::Retry(Problem::StartNote(_)) => Err("补正后的新建请求含有不支持的 params_note，本轮没有提交后台操作。可以点「＋」选择项目或独立临时目录直接发送。".into()),
        Output::Retry(_) => Err("聊天模型没有按要求返回正文，本轮没有提交后台操作。".into()),
        Output::Tool(mut call) if target.is_some() && call.tool == "work" => {
            let (request, mut answer) = parse_work(&mut call.params)?;
            if Target::of(&request, answer.based_on.as_ref()) != target {
                return Err("补正后的操作或目标项目不一致，或接续来源、请求编号有变化。本轮没有提交后台操作。".into());
            }
            answer.selection = menu.resolve(&answer.model)?;
            Ok(Decision::Work(request, answer))
        }
        Output::Tool(_) => Err("补充正文时模型返回了工具请求，本轮没有提交后台操作。".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_only_identifies_a_valid_start_for_one_correction() {
        let mut params = json!({"action":"start","goal":"给我写一个鹈鹕骑单车的html",
            "workspace":"project","project_id":"A","request_id":"same",
            "based_on":{"work_id":"old","run_id":"prior"},"params_note":"不要执行这份草稿"});
        assert!(parse_work(&mut params.clone()).is_err());
        assert!(work::parse("work", &params).is_err());
        let envelope = |args: &Value| json!({"tool":"work","params":args}).to_string();
        let draft = envelope(&params);
        let Ok(Output::Retry(Problem::StartNote(target))) = decode(&draft, Some("stop")) else {
            panic!("expected a correction, never a dispatch");
        };
        assert!(decode(&draft, Some("length")).is_err());
        assert!(matches!(
            decode(&json!({"reply":draft}).to_string(), Some("stop")),
            Ok(Output::Text(_))
        ));
        let binding = |mut args| {
            let (request, start) = parse_work(&mut args).unwrap();
            Target::of(&request, start.based_on.as_ref())
        };
        params.as_object_mut().unwrap().remove("params_note");
        assert_eq!(binding(params.clone()).as_ref(), Some(&target));
        for (key, value) in [
            ("based_on", json!(null)),
            ("based_on", json!({"work_id":"old","run_id":"new"})),
            ("request_id", json!("other")),
            ("project_id", json!("B")),
        ] {
            let mut changed = params.clone();
            changed[key] = value;
            assert_ne!(binding(changed).as_ref(), Some(&target));
        }
        for mut invalid in [
            json!({"action":"list"}),
            json!({"action":"cancel","work_id":"w","run_id":"r"}),
            json!({"action":"resume","work_id":"w","run_id":"r"}),
            json!({"action":"supplement","work_id":"w","run_id":"r","message":"ok"}),
            json!({"action":"start","goal":" "}),
            json!({"action":"start","goal":"test","workspace":"project"}),
            json!({"action":"start","goal":"test","auto_pilot":true}),
            json!({"action":"start","goal":"test","answer":"<｜DSML｜ calls>"}),
        ] {
            invalid["params_note"] = json!("test");
            assert!(
                decode(&envelope(&invalid), Some("stop")).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn only_a_single_complete_start_can_be_reconsidered() {
        let frame = r#"<｜DSML｜ calls>
<｜DSML｜ invoke name="work">
<｜DSML｜ parameter name="params" string="false">{"action":"start","goal":"读文件","workspace":"project","project_id":"A"}</｜DSML｜ parameter>
</｜DSML｜ invoke>
</｜DSML｜ calls>"#;
        let target = Target::from_frame(frame).unwrap();
        let search = frame.replace("\"goal\":", "\"activity\":\"search\",\"goal\":");
        assert_eq!(Target::from_frame(&search).as_ref(), Some(&target));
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
