use pikko_agent::Tier;
use pikko_agent::ipc::{Request, Response};
use uuid::Uuid;

#[test]
fn requests_round_trip_as_one_line_of_json() {
    let reqs = [
        Request::Ask { text: "brightness up".into() },
        Request::Approve { id: Uuid::new_v4() },
        Request::Undo,
        Request::SetTier { action: "audio.volume".into(), tier: Tier::AsksFirst },
    ];
    for r in reqs {
        let line = serde_json::to_string(&r).unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(serde_json::from_str::<Request>(&line).unwrap(), r);
    }
}

#[test]
fn responses_round_trip() {
    let r = Response::NeedsApproval {
        id: Uuid::new_v4(),
        summary: "Free up 1.0 GB (2 items)".into(),
        details: vec!["/home/a/x".into()],
        not_run: vec![],
    };
    let line = serde_json::to_string(&r).unwrap();
    assert_eq!(serde_json::from_str::<Response>(&line).unwrap(), r);
    let h = Response::History(vec![]);
    assert_eq!(serde_json::from_str::<Response>(&serde_json::to_string(&h).unwrap()).unwrap(), h);
}
