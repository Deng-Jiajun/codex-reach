use super::*;
use crate::permissions;
use tokio::sync::oneshot::error::TryRecvError;

fn snapshot() -> Value {
    json!({
        "thread":{"id":"chat","status":{"type":"active","activeFlags":[]},"name":"Local",
            "turns":[{"id":"t","status":"inProgress","items":[
                {"type":"agentMessage","id":"msg","text":"here"}
            ]}]},
        "approvalPolicy":"on-request","approvalsReviewer":"user",
        "sandbox":{"type":"readOnly"},"model":"m","reasoningEffort":"high"
    })
}

fn question() -> Value {
    json!({"method":"item/tool/requestUserInput","id":7,"params":{
        "turnId":"t","threadId":"chat","questions":[{"id":"q","question":"pick"}]}})
}

#[test]
fn endpoint_has_no_remote_host_and_needs_both_process_ids() {
    assert!("24000:12:34".parse::<Endpoint>().is_ok());
    for bad in [
        "0:12:34",
        "hostname:24000:12:34",
        "65536:12:34",
        "123:0:23",
        "123:23:0",
        "123",
        "123:23",
        "123:12:34:56",
        "ws://127.0.0.1:123",
    ] {
        assert!(bad.parse::<Endpoint>().is_err(), "{bad}");
    }
}

#[test]
fn snapshot_precedes_replayed_questions_and_never_routes_by_turn_alone() {
    let mut state = State {
        connected: true,
        pending: HashMap::new(),
        feeds: HashMap::new(),
    };
    let (reply, mut result) = oneshot::channel();
    state.pending.insert(
        "subscribe".into(),
        Pending {
            subscribe: Some("chat".into()),
            reply,
        },
    );
    state.receive(json!({"id":"subscribe","result":snapshot()}));
    assert!(state.receive(question()));
    assert!(result.try_recv().unwrap().is_ok());
    let active = state.feeds["chat"].view();
    assert_eq!(active["requests"].as_array().unwrap().len(), 1);
    assert!(!state.receive(question()));
    assert!(!state.receive(json!({"method":"turn/completed",
        "params":{"turn":{"id":"t","status":"completed"},"threadId":"unrelated"}})));
    assert_eq!(state.feeds["chat"].view(), active);
    assert!(state.receive(json!({"method":"thread/closed","params":{"threadId":"chat"}})));
    assert!(!state.receive(question()));
    assert!(state.feeds.is_empty());
    assert!(Feed::new("different", &snapshot()).is_err());
    assert_eq!(
        Feed::resume_params("chat"),
        json!({"threadId":"chat",
        "initialTurnsPage":{"limit":10,"itemsView":"full"}})
    );
}

#[test]
fn deltas_extend_the_snapshot_and_completion_retains_items() {
    let mut feed = Feed::new("chat", &snapshot()).unwrap();
    let previous = feed.cursor();
    assert!(feed.apply(&json!({"method":"item/agentMessage/delta",
        "params":{"turnId":"t","itemId":"msg","delta":" now"}})));
    assert_ne!(previous, feed.cursor());
    let active = feed.view();
    assert_eq!(active["turns"][0]["messages"][0]["text"], "here now");
    assert_eq!(active["activeTurnId"], "t");
    assert_eq!(active["editableTurn"], Value::Null);
    assert!(
        feed.apply(&json!({"method":"item/completed","params":{"turnId":"t",
        "item":{"type":"agentMessage","id":"msg","text":"complete"}}}))
    );
    assert!(feed.apply(&json!({"method":"turn/completed",
        "params":{"turn":{"id":"t","status":"completed","items":[]}}})));
    assert!(
        feed.apply(&json!({"method":"thread/status/changed","params":{"status":{"type":"idle"}}}))
    );
    let done = feed.view();
    assert_eq!(done["turns"][0]["messages"][0]["text"], "complete");
    assert_eq!(done["activeTurnId"], Value::Null);
    assert_eq!(done["status"], "idle");
}

#[test]
fn request_replies_are_scoped_and_require_the_matching_resolution() {
    let mut first = Feed::new("chat", &snapshot()).unwrap();
    let mut second = Feed::new("chat", &snapshot()).unwrap();
    for feed in [&mut first, &mut second] {
        assert!(feed.apply(&question()));
    }
    let id = first.view()["requests"][0]["id"].clone();
    let answer = json!({"answers":{"q":{"answers":["a"]}}});
    assert!(second.response("chat", &id, &answer).is_err());
    assert!(first.response("chat", &id, &json!({})).is_err());
    let (frame, mut ack) = first.response("chat", &id, &answer).unwrap();
    assert_eq!(frame, json!({"id":7,"result":answer}));
    assert!(first.response("chat", &id, &answer).is_err());
    let resolve = |n| json!({"method":"serverRequest/resolved","params":{"requestId":n}});
    first.apply(&resolve(8));
    assert_eq!(ack.try_recv(), Err(TryRecvError::Empty));
    first.apply(&resolve(7));
    assert_eq!(ack.try_recv(), Ok(()));
    assert_eq!(first.view()["requests"], json!([]));
    assert!(first.response("chat", &id, &answer).is_err());
    let id = second.view()["requests"][0]["id"].clone();
    let (_, mut ack) = second.response("chat", &id, &answer).unwrap();
    second.apply(
        &json!({"method":"turn/completed","params":{"turn":{"id":"t","status":"interrupted"}}}),
    );
    assert_eq!(ack.try_recv(), Err(TryRecvError::Closed));
}

#[test]
fn only_the_requested_settings_confirm_a_save() {
    let mut feed = Feed::new("chat", &snapshot()).unwrap();
    let ask = permissions::MODES[0].settings();
    let model = json!({"model":"m","effort":"persistent"});
    assert!(!feed.matches_settings(&ask));
    assert!(!feed.matches_settings(&model));
    feed.apply(
        &json!({"method":"thread/settings/updated","params":{"threadSettings":{
            "activePermissionProfile":{"id":":workspace"},"approvalPolicy":"on-request",
            "approvalsReviewer":"user","model":"m","effort":"persistent"
        }}}),
    );
    assert!(feed.matches_settings(&ask));
    assert!(!feed.matches_settings(&permissions::MODES[1].settings()));
    assert!(feed.matches_settings(&model));
    assert!(!feed.matches_settings(&json!({"model":"other","effort":"persistent"})));
}
