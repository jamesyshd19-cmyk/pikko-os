use std::sync::Arc;

use pikko_agent::platform::Platform;
use pikko_agent::tools::default_registry_for;
use pikko_agent::undo::{CommandRunner, FakeRunner, run_command_with};
use pikko_agent::{Outcome, Registry};
use serde_json::{Value, json};

const BRIGHTNESS_50: &str = "intel_backlight,backlight,500,50%,1000";

fn setup(output: &str) -> (Registry, FakeRunner) {
    let runner = FakeRunner::new(output);
    let reg = default_registry_for(Platform::Linux, Arc::new(runner.clone()), "/tmp/pikko-test-staging".into());
    (reg, runner)
}

async fn run(reg: &Registry, tool: &str, args: Value) -> (String, Outcome) {
    let t = reg.get(tool).unwrap_or_else(|| panic!("missing tool {tool}"));
    let plan = t.plan(&args).await.unwrap();
    let out = t.apply(&plan, &args).await.unwrap();
    (plan.summary, out)
}

fn last(runner: &FakeRunner) -> Vec<String> {
    runner.calls().last().unwrap().clone()
}

#[tokio::test]
async fn set_brightness_argv_and_summary() {
    let (reg, runner) = setup("");
    let (summary, _) = run(&reg, "display.set_brightness", json!({"percent": 40})).await;
    assert_eq!(summary, "Set brightness to 40%");
    assert_eq!(last(&runner), vec!["brightnessctl", "set", "40%"]);
}

#[tokio::test]
async fn percent_is_clamped() {
    let (reg, runner) = setup("");
    run(&reg, "display.set_brightness", json!({"percent": 250})).await;
    assert_eq!(last(&runner), vec!["brightnessctl", "set", "100%"]);
    run(&reg, "audio.set_volume", json!({"percent": -5})).await;
    assert_eq!(last(&runner), vec!["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@", "0.00"]);
}

#[tokio::test]
async fn adjust_brightness_reads_then_sets_an_absolute_value() {
    let (reg, runner) = setup(BRIGHTNESS_50);
    let (summary, _) = run(&reg, "display.adjust_brightness", json!({"delta": 10})).await;
    assert_eq!(summary, "Set brightness to 60%");
    assert_eq!(last(&runner), vec!["brightnessctl", "set", "60%"]);
}

#[tokio::test]
async fn set_volume_argv() {
    let (reg, runner) = setup("");
    let (summary, _) = run(&reg, "audio.set_volume", json!({"percent": 35})).await;
    assert_eq!(summary, "Set volume to 35%");
    assert_eq!(last(&runner), vec!["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@", "0.35"]);
}

#[tokio::test]
async fn adjust_volume_clamps_at_zero() {
    let (reg, runner) = setup("Volume: 0.05");
    let (summary, _) = run(&reg, "audio.adjust_volume", json!({"delta": -10})).await;
    assert_eq!(summary, "Set volume to 0%");
    assert_eq!(last(&runner), vec!["wpctl", "set-volume", "@DEFAULT_AUDIO_SINK@", "0.00"]);
}

#[tokio::test]
async fn mute_and_unmute_argv() {
    let (reg, runner) = setup("");
    let (summary, _) = run(&reg, "audio.mute", json!({"on": true})).await;
    assert_eq!(summary, "Mute the sound");
    assert_eq!(last(&runner), vec!["wpctl", "set-mute", "@DEFAULT_AUDIO_SINK@", "1"]);
    let (summary, _) = run(&reg, "audio.mute", json!({"on": false})).await;
    assert_eq!(summary, "Turn the sound back on");
    assert_eq!(last(&runner), vec!["wpctl", "set-mute", "@DEFAULT_AUDIO_SINK@", "0"]);
}

#[tokio::test]
async fn actions_match_the_policy_names() {
    let (reg, _) = setup("");
    assert_eq!(reg.get("display.set_brightness").unwrap().action(), "display.brightness");
    assert_eq!(reg.get("audio.mute").unwrap().action(), "audio.volume");
}

#[tokio::test]
async fn bad_arguments_give_a_plain_error() {
    let (reg, _) = setup("");
    let err = reg.get("display.set_brightness").unwrap().plan(&json!({})).await.unwrap_err();
    assert!(err.to_string().contains("how bright"));
}

#[tokio::test]
async fn brightness_never_goes_below_five_percent() {
    let (reg, runner) = setup("");
    run(&reg, "display.set_brightness", json!({"percent": 0})).await;
    assert_eq!(last(&runner), vec!["brightnessctl", "set", "5%"]);
    let (reg, runner) = setup(BRIGHTNESS_50);
    let (summary, _) = run(&reg, "display.adjust_brightness", json!({"delta": -100})).await;
    assert_eq!(summary, "Set brightness to 5%");
    assert_eq!(last(&runner), vec!["brightnessctl", "set", "5%"]);
}

#[tokio::test]
async fn a_slow_command_does_not_stall_other_work() {
    use std::time::{Duration, Instant};
    let runner = FakeRunner::new("").with_delay(Duration::from_millis(400));
    let reg = Arc::new(default_registry_for(Platform::Linux, Arc::new(runner), "/tmp/pikko-test-staging".into()));
    let slow = {
        let reg = reg.clone();
        tokio::spawn(async move {
            let t = reg.get("audio.set_volume").unwrap();
            let args = json!({"percent": 30});
            let plan = t.plan(&args).await.unwrap();
            t.apply(&plan, &args).await
        })
    };
    let start = Instant::now();
    tokio::time::sleep(Duration::from_millis(20)).await;
    tokio::task::yield_now().await;
    assert!(start.elapsed() < Duration::from_millis(250), "the runtime was blocked");
    assert!(slow.await.unwrap().is_ok());
}

#[tokio::test]
async fn a_stuck_command_gives_up_with_a_plain_message() {
    use std::time::Duration;
    let runner: Arc<dyn CommandRunner> =
        Arc::new(FakeRunner::new("").with_delay(Duration::from_millis(500)));
    let err = run_command_with(&runner, &["wpctl", "status"], Duration::from_millis(50))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("too long"), "{err}");
}
