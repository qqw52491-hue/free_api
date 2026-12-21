use super::scheduler;
use crate::agent::plan_tree::scope::Scope;
use crate::agent::plan_tree::types::{NodeResult, PlanExecutionReport, PlanNode, ToolInvoker};
use serde_json::{json, Value};
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub(crate) type ScheduledInvoker = Arc<
    dyn Fn(
            String,
            Option<String>,
            Value,
            OwnedSemaphorePermit,
        ) -> Pin<Box<dyn Future<Output = Result<Value, String>> + Send>>
        + Send
        + Sync,
>;

struct Execution {
    invoke: ScheduledInvoker,
    slots: Arc<Semaphore>,
    total: AtomicUsize,
    succeeded: AtomicUsize,
    failed: AtomicUsize,
    timed_out: AtomicUsize,
}

// Assign auto IDs in input order before starting any concurrent branch.
// This also keeps a group's $id[index] stable across scheduling windows.
fn number_nodes(node: &mut PlanNode, scope: &Scope) {
    let children = match node {
        PlanNode::Seq(children) => Some(children),
        PlanNode::Obj(obj) => {
            obj.id.get_or_insert_with(|| scope.next_index_id());
            obj.parallel.as_mut()
        }
    };
    if let Some(children) = children {
        for child in children {
            number_nodes(child, scope);
        }
    }
}

/// 执行计划树的主入口
pub async fn execute_plan_tree(
    plan: &PlanNode,
    invoker: ToolInvoker,
    scope: Option<Scope>,
) -> PlanExecutionReport {
    let invoke: ScheduledInvoker = Arc::new(move |tool, _action, args, permit| {
        let task = invoker(tool, args);
        Box::pin(async move {
            let _permit = permit;
            task.await
        })
    });
    execute_scheduled(plan, invoke, scope, scheduler::slots()).await
}

pub(crate) async fn execute_scheduled(
    plan: &PlanNode,
    invoke: ScheduledInvoker,
    scope: Option<Scope>,
    slots: Arc<Semaphore>,
) -> PlanExecutionReport {
    let start = Instant::now();
    let scope = scope.unwrap_or_default();
    let execution = Arc::new(Execution {
        invoke,
        slots,
        total: AtomicUsize::new(0),
        succeeded: AtomicUsize::new(0),
        failed: AtomicUsize::new(0),
        timed_out: AtomicUsize::new(0),
    });
    let mut plan = plan.clone();
    number_nodes(&mut plan, &scope);
    let res = run_node_recursive(plan, execution.clone(), scope.clone()).await;

    let elapsed = start.elapsed().as_millis() as u64;
    let total = execution.total.load(Ordering::SeqCst);
    let succ = execution.succeeded.load(Ordering::SeqCst);
    let fail = execution.failed.load(Ordering::SeqCst);
    let timed = execution.timed_out.load(Ordering::SeqCst);

    match res {
        Ok(results_val) => PlanExecutionReport {
            success: fail == 0 && timed == 0,
            total_steps: total,
            successful_steps: succ,
            failed_steps: fail,
            timed_out_steps: timed,
            elapsed_total_ms: elapsed,
            status: "completed".to_string(),
            error_summary: if fail > 0 || timed > 0 {
                let mut err_details = Vec::new();
                fn extract_errs(val: &serde_json::Value, errs: &mut Vec<String>) {
                    if let serde_json::Value::Array(arr) = val {
                        for item in arr {
                            extract_errs(item, errs);
                        }
                    } else if let serde_json::Value::Object(obj) = val {
                        if obj.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                            let id = obj.get("id").and_then(|v| v.as_str()).unwrap_or("?");
                            let tool = obj.get("tool").and_then(|v| v.as_str()).unwrap_or("?");
                            let err_msg = obj
                                .get("error")
                                .and_then(|v| v.as_str())
                                .unwrap_or("未知错误");
                            errs.push(format!("- 分支 [{}] ({}) 报错: {}", id, tool, err_msg));
                        }
                    }
                }
                extract_errs(&results_val, &mut err_details);

                if err_details.is_empty() {
                    Some(format!("并行分支中有 {} 个失败或超时", fail + timed))
                } else {
                    Some(format!(
                        "并行分支中有 {} 个失败或超时:\n{}",
                        fail + timed,
                        err_details.join("\n")
                    ))
                }
            } else {
                None
            },
            results: results_val,
        },
        Err((err, _)) => PlanExecutionReport {
            success: false,
            total_steps: total,
            successful_steps: succ,
            failed_steps: fail,
            timed_out_steps: timed,
            elapsed_total_ms: elapsed,
            status: "interrupted_by_error".to_string(),
            error_summary: Some(err.clone()),
            // Fail-fast leaves earlier results in Scope. Keep them in the durable
            // report instead of discarding successful reads when a later leaf fails.
            results: json!({ "interrupted_error": err, "scope_values": scope.values.read().await.clone() }),
        },
    }
}

fn run_node_recursive(
    node: PlanNode,
    execution: Arc<Execution>,
    scope: Scope,
) -> Pin<Box<dyn Future<Output = Result<Value, (String, Value)>> + Send>> {
    Box::pin(async move {
        match node {
            // ── 规则 1：串行节点组 (Seq) -> Fail-Fast ──
            PlanNode::Seq(children) => {
                let mut results = Vec::with_capacity(children.len());
                for child in children {
                    let child_res =
                        run_node_recursive(child, execution.clone(), scope.clone()).await?; // Fail-Fast: 一旦 Err，立刻中断整条串行链路并退出

                    results.push(child_res);
                }
                Ok(Value::Array(results))
            }

            // ── 规则 2：对象节点 (可能为并行组，或叶子工具) ──
            PlanNode::Obj(mut obj) => {
                let assigned_id = obj.id.take().expect("number_nodes assigns all IDs");
                if let Some(children) = obj.parallel.take() {
                    let jobs = children.into_iter().enumerate().map(|(index, child)| {
                        let execution = execution.clone();
                        let branch = scope.fork();
                        let id = match &child {
                            PlanNode::Obj(node) => node.id.clone(),
                            PlanNode::Seq(_) => None,
                        }
                        .unwrap_or_else(|| format!("{assigned_id}[{index}]"));
                        async move {
                            let (_, handle) = crate::task_registry::TaskRegistry::global()
                                .spawn_with_handle(
                                    crate::task_registry::TaskKind::PlanLeaf,
                                    format!("plan-leaf:{id}"),
                                    run_node_recursive(child, execution.clone(), branch.clone()),
                                );
                            let result = match handle.await {
                                Ok(Ok(val)) => val,
                                Ok(Err((_, leaf))) => leaf,
                                Err(join_err) => {
                                    execution.failed.fetch_add(1, Ordering::SeqCst);
                                    json!({"ok":false,"tool":"parallel","id":id,"error":format!("Task join error: {join_err}")})
                                }
                            };
                            (result, branch)
                        }
                    });
                    let completed = scheduler::ordered(jobs).await;
                    let mut results = Vec::with_capacity(completed.len());
                    for (result, branch) in completed {
                        scope.merge(branch).await;
                        results.push(result);
                    }
                    let group_val = Value::Array(results);
                    scope.set(assigned_id.clone(), group_val.clone()).await;
                    scope
                        .set(
                            assigned_id.trim_start_matches('$').to_string(),
                            group_val.clone(),
                        )
                        .await;

                    return Ok(group_val);
                }

                // 分支 2.2：原子叶子节点 (调用真实工具，带超时与变量替换)
                execution.total.fetch_add(1, Ordering::SeqCst);
                let tool_name = obj.get_tool();
                let timeout_dur = obj.get_timeout();

                // Only leaves take permits. Groups waiting on descendants cannot
                // exhaust the pool. Queue time is outside the leaf timeout.
                let permit = execution.slots.clone().acquire_owned().await.map_err(|_| {
                    execution.failed.fetch_add(1, Ordering::SeqCst);
                    let error = "执行已中断，该分支未启动";
                    (
                        error.to_owned(),
                        json!({"ok":false,"tool":tool_name,"id":assigned_id,"error":error}),
                    )
                })?;
                // 解析参数中的 $id 变量引用
                let resolved_args = match obj.get_args() {
                    Ok(raw_args) => Ok(scope.resolve_value(&raw_args).await),
                    Err(error) => Err(error),
                };
                let start_step = Instant::now();
                let invoker_future = async {
                    (execution.invoke)(tool_name.clone(), obj.action, resolved_args?, permit).await
                };

                // 超时守卫
                let exec_res = tokio::time::timeout(timeout_dur, invoker_future).await;
                let elapsed_ms = start_step.elapsed().as_millis() as u64;

                match exec_res {
                    Ok(Ok(success_data)) => {
                        execution.succeeded.fetch_add(1, Ordering::SeqCst);
                        let node_res = NodeResult::success(
                            Some(assigned_id.clone()),
                            Some(tool_name),
                            success_data.clone(),
                            elapsed_ms,
                        );
                        let res_json =
                            serde_json::to_value(&node_res).unwrap_or(json!({ "ok": true }));

                        // 写入 Scope：同时支持带 $ 和不带 $ 的键
                        scope.set(assigned_id.clone(), success_data.clone()).await;
                        scope
                            .set(
                                assigned_id.trim_start_matches('$').to_string(),
                                success_data,
                            )
                            .await;

                        Ok(res_json)
                    }
                    Ok(Err(tool_err)) => {
                        execution.failed.fetch_add(1, Ordering::SeqCst);
                        let node_res = NodeResult::failure(
                            Some(assigned_id.clone()),
                            Some(tool_name.clone()),
                            tool_err.clone(),
                            false,
                            elapsed_ms,
                        );
                        let res_json =
                            serde_json::to_value(&node_res).unwrap_or(json!({ "ok": false }));

                        // 写入 Scope 错误状态
                        scope.set(assigned_id.clone(), res_json.clone()).await;
                        scope
                            .set(
                                assigned_id.trim_start_matches('$').to_string(),
                                res_json.clone(),
                            )
                            .await;

                        // 叶子调用失败返回带有失败详情的 Err 供上层判断 (如果是串行则中断，如果是并行由 tokio::spawn 捕获)
                        Err((
                            format!("工具 [{}] 执行失败: {}", tool_name, tool_err),
                            res_json,
                        ))
                    }
                    Err(_timeout_err) => {
                        execution.timed_out.fetch_add(1, Ordering::SeqCst);
                        let err_msg =
                            format!("工具 [{}] 执行超时 ({}s)", tool_name, timeout_dur.as_secs());
                        let node_res = NodeResult::failure(
                            Some(assigned_id.clone()),
                            Some(tool_name.clone()),
                            err_msg.clone(),
                            true,
                            elapsed_ms,
                        );
                        let res_json =
                            serde_json::to_value(&node_res).unwrap_or(json!({ "ok": false }));

                        scope.set(assigned_id.clone(), res_json.clone()).await;
                        scope
                            .set(
                                assigned_id.trim_start_matches('$').to_string(),
                                res_json.clone(),
                            )
                            .await;

                        Err((err_msg, res_json))
                    }
                }
            }
        }
    })
}
