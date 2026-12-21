use super::{execute_plan_tree, executor, output, scheduler, PlanNode, ToolInvoker};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering::SeqCst},
    Arc,
};
use tokio::{
    sync::Barrier,
    time::{sleep, timeout, Duration},
};

fn leaves(range: std::ops::Range<usize>) -> Vec<Value> {
    range
        .map(|n| json!({"tool":"probe","params":{"n":n}}))
        .collect()
}

#[tokio::test]
async fn nested_groups_share_five_slots_and_keep_order_across_failures() {
    let plan: PlanNode = serde_json::from_value(json!({"parallel":[
        {"id":"left","parallel":leaves(0..6)},
        {"id":"right","parallel":leaves(6..12)}
    ]}))
    .unwrap();
    let stats = Arc::new((
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        Barrier::new(5),
    ));
    let shared = stats.clone();
    let invoke: ToolInvoker = Arc::new(move |_, args| {
        let shared = shared.clone();
        Box::pin(async move {
            let (calls, active, peak, first_wave) = &*shared;
            let n = args["n"].as_u64().unwrap();
            peak.fetch_max(active.fetch_add(1, SeqCst) + 1, SeqCst);
            if calls.fetch_add(1, SeqCst) < 5 {
                first_wave.wait().await;
            }
            sleep(Duration::from_millis(12 - n)).await;
            active.fetch_sub(1, SeqCst);
            if n == 2 {
                Err("failed once".into())
            } else {
                Ok(json!({"output":format!("result {n}")}))
            }
        })
    });
    let report = timeout(
        Duration::from_secs(5),
        execute_plan_tree(&plan, invoke, None),
    )
    .await
    .unwrap();
    assert_eq!((stats.0.load(SeqCst), stats.2.load(SeqCst)), (12, 5));
    assert_eq!(
        (
            report.total_steps,
            report.successful_steps,
            report.failed_steps
        ),
        (12, 11, 1)
    );
    for n in 0..12 {
        let row = &report.results[n / 6][n % 6];
        assert_eq!(row["id"], format!("${}", n + 1));
        if n == 2 {
            assert_eq!(row["error"], "failed once");
        } else {
            assert_eq!(row["data"]["output"], format!("result {n}"));
        }
    }
    let last = output::select_branch(&report.to_llm_feedback(), &json!({"branch_id":"$12"}))
        .unwrap()
        .unwrap();
    assert_eq!(last.text, "result 11");
}

#[tokio::test]
async fn queue_wait_does_not_consume_timeout_or_wait_for_slowest_sibling() {
    let mut branches = leaves(0..8);
    branches[1]["timeout_ms"] = json!(10);
    branches[5]["timeout_ms"] = json!(5);
    let plan = serde_json::from_value(json!({"parallel":branches})).unwrap();
    let ready = Arc::new(tokio::sync::Notify::new());
    let invoke: ToolInvoker = Arc::new(move |_, args| {
        let ready = ready.clone();
        Box::pin(async move {
            match args["n"].as_u64().unwrap() {
                0 => ready.notified().await,
                1 => std::future::pending().await,
                2..=4 => sleep(Duration::from_millis(40)).await,
                5 => ready.notify_one(),
                _ => {}
            }
            Ok(args)
        })
    });
    let report = timeout(
        Duration::from_secs(5),
        execute_plan_tree(&plan, invoke, None),
    )
    .await
    .unwrap();
    assert_eq!((report.successful_steps, report.timed_out_steps), (7, 1));
    assert_eq!(report.results[1]["timed_out"], true);
    assert_eq!(report.results[5]["ok"], true);
}

#[tokio::test]
async fn interrupt_prevents_queued_calls_from_starting() {
    let plan = serde_json::from_value(json!({"parallel":leaves(0..12)})).unwrap();
    let guard = scheduler::QueueGuard(scheduler::slots());
    let slots = guard.0.clone();
    let started = Arc::new(Barrier::new(6));
    let release = Arc::new(Barrier::new(6));
    let calls = Arc::new(AtomicUsize::new(0));
    let invoke: executor::ScheduledInvoker = {
        let (s, r, c) = (started.clone(), release.clone(), calls.clone());
        Arc::new(move |_, _, args, permit| {
            let (s, r, c) = (s.clone(), r.clone(), c.clone());
            Box::pin(async move {
                let _permit = permit;
                c.fetch_add(1, SeqCst);
                s.wait().await;
                r.wait().await;
                Ok(args)
            })
        })
    };
    let run = executor::execute_scheduled(&plan, invoke, None, slots);
    let stop = async {
        started.wait().await;
        drop(guard);
        release.wait().await;
    };
    let (report, ()) = timeout(Duration::from_secs(5), async { tokio::join!(run, stop) })
        .await
        .unwrap();
    assert_eq!(calls.load(SeqCst), 5);
    assert_eq!((report.successful_steps, report.failed_steps), (5, 7));
    assert_eq!(report.results[11]["error"], "执行已中断，该分支未启动");
}

#[tokio::test]
async fn later_windows_keep_literal_arguments_and_publish_results_after_the_group() {
    let plan = serde_json::from_value(json!([
        {"id":"before","tool":"probe","params":{"n":42}},
        {"id":"group","parallel":[
            {"id":"early","tool":"probe","params":{"n":1}},
            {"tool":"probe"},{"tool":"probe"},{"tool":"probe"},{"tool":"probe"},
            {"id":"late","tool":"probe","params":{"literal":"$early.n","from_parent":"$before.n"}}
        ]},
        {"id":"after","tool":"probe","params":{"first":"$early.n","last":"$late.from_parent"}}
    ]))
    .unwrap();
    let invoke: ToolInvoker = Arc::new(|_, args| {
        Box::pin(async move {
            if args.get("n").is_none() {
                sleep(Duration::from_millis(20)).await;
            }
            Ok(args)
        })
    });
    let report = execute_plan_tree(&plan, invoke, None).await;
    assert_eq!(
        report.results[1][5]["data"],
        json!({"literal":"$early.n","from_parent":42})
    );
    assert_eq!(report.results[2]["data"], json!({"first":1,"last":42}));
}

#[tokio::test]
async fn timed_out_workers_keep_their_slots_until_they_exit() {
    let mut branches = leaves(0..6);
    for branch in &mut branches {
        branch["timeout_ms"] = json!(10);
    }
    let plan = serde_json::from_value(json!({"parallel":branches})).unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let invoke: executor::ScheduledInvoker = Arc::new(move |_, _, args, permit| {
        let tx = tx.clone();
        Box::pin(async move {
            // A blocking worker holds its permit even if its caller times out.
            let n = args["n"].as_u64().unwrap();
            tx.send((n, permit)).unwrap();
            if n < 5 {
                std::future::pending::<()>().await;
            }
            Ok(args)
        })
    });
    let run = executor::execute_scheduled(&plan, invoke, None, scheduler::slots());
    let workers = async {
        let mut held = Vec::new();
        for _ in 0..5 {
            held.push(rx.recv().await.unwrap());
        }
        sleep(Duration::from_millis(50)).await;
        assert!(rx.try_recv().is_err());
        drop(held.pop());
        assert_eq!(rx.recv().await.unwrap().0, 5);
    };
    let (report, ()) = timeout(Duration::from_secs(5), async { tokio::join!(run, workers) })
        .await
        .unwrap();
    assert_eq!((report.timed_out_steps, report.successful_steps), (5, 1));
}
