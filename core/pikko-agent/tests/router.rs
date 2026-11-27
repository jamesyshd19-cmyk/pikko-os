use pikko_agent::ToolCall;
use pikko_agent::router::{Route, route};
use serde_json::json;

fn direct(tool: &str, args: serde_json::Value) -> Route {
    Route::Direct(ToolCall { tool: tool.into(), args })
}

#[test]
fn brightness_up() {
    assert_eq!(route("brightness up", false), direct("display.adjust_brightness", json!({"delta": 10})));
}

#[test]
fn volume_down() {
    assert_eq!(route("turn the volume down", false), direct("audio.adjust_volume", json!({"delta": -10})));
}

#[test]
fn mute() {
    assert_eq!(route("mute", false), direct("audio.mute", json!({"on": true})));
    assert_eq!(route("Unmute", false), direct("audio.mute", json!({"on": false})));
}

#[test]
fn set_brightness_percent() {
    assert_eq!(route("set brightness to 40%", false), direct("display.set_brightness", json!({"percent": 40})));
}

#[test]
fn making_things_go_to_cloud_unless_device_only() {
    assert_eq!(route("make 3 slides about my bakery", false), Route::Cloud);
    assert_eq!(route("make 3 slides about my bakery", true), Route::Local);
}

#[test]
fn everything_else_is_local() {
    assert_eq!(route("why is my laptop slow", false), Route::Local);
    assert_eq!(route("why is the volume so low on this video", false), Route::Local);
}

#[test]
fn free_up_space_is_a_direct_cleanup() {
    for text in ["free up space", "Free up some disk space please", "clean up my computer"] {
        assert_eq!(route(text, false), direct("storage.cleanup", json!({})), "{text}");
    }
}

#[test]
fn only_real_make_something_requests_go_to_the_cloud() {
    for text in [
        "write a leave letter",
        "make 3 slides about my bakery",
        "create a spreadsheet for monthly expenses",
        "build me a timetable",
        "draft an email to the landlord",
        "generate a poster for the sale",
    ] {
        assert_eq!(route(text, false), Route::Cloud, "{text}");
    }
    for text in [
        "make the text bigger",
        "uninstall this app",
        "why is the app slow",
        "open the document I was reading",
        "write down my wifi password",
        "create a new folder called taxes",
    ] {
        assert_eq!(route(text, false), Route::Local, "{text}");
    }
}

#[test]
fn the_artefact_noun_must_follow_the_verb_closely() {
    for text in ["create a reminder to email mom", "write a note about the report"] {
        assert_eq!(route(text, false), Route::Local, "{text}");
    }
    for text in ["make me a presentation about our bakery", "write a leave letter to my manager"] {
        assert_eq!(route(text, false), Route::Cloud, "{text}");
    }
}
