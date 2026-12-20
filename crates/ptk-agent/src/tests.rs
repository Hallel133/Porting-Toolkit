use std::fs;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use anthropic::transport::mock::MockHttpClient;
use anthropic::types::beta::messages::{BetaContentBlockParam, BetaMessage, BetaToolUseBlockParam};
use serde_json::{Value, json};

use crate::tools::{Call, Workspace};
use crate::{Agent, End, Event, Mode, Risk};

struct Fixture {
    tmp: tempfile::TempDir,
    ws: Workspace,
}

impl Fixture {
    fn project(&self) -> std::path::PathBuf {
        self.tmp.path().join("my project")
    }
    fn game(&self) -> std::path::PathBuf {
        self.tmp.path().join("game")
    }
    fn call(&self, name: &str, input: Value) -> Result<String, String> {
        let call = Call::parse(name, &input)?;
        self.ws
            .run(&call, &AtomicBool::new(false), &mut |_| {})
            .map(|o| o.text)
    }
}

fn fixture() -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let (project, game) = (tmp.path().join("my project"), tmp.path().join("game"));
    ptk_core::project::init(
        &project,
        Default::default(),
        &ptk_core::targets::TargetRegistry::builtin(),
    )
    .unwrap();
    fs::create_dir_all(game.join("data")).unwrap();
    fs::write(game.join("readme.txt"), "line one\nEngine: Foo 2\n").unwrap();
    let mut bin = b"\x00\x01FOOPAK\x00version 1.2.3\x00\x00".to_vec();
    bin.extend("wide text".encode_utf16().flat_map(u16::to_le_bytes));
    fs::write(game.join("data/main.bin"), bin).unwrap();
    let ws = Workspace::new(&project, Some(&game)).unwrap();
    Fixture { tmp, ws }
}

#[test]
fn looks_at_text_and_binary_files() {
    let f = fixture();
    let l = f
        .call("list_files", json!({"path": "game", "recursive": true}))
        .unwrap();
    assert!(l.contains("data/main.bin") && l.contains("readme.txt"));
    let r = f
        .call(
            "read_file",
            json!({"path": "game/readme.txt", "first_line": 2}),
        )
        .unwrap();
    assert_eq!(r, "2\tEngine: Foo 2\n");
    let s = f
        .call("search_files", json!({"path": "game", "text": "foo"}))
        .unwrap();
    assert!(
        s.contains("data/main.bin @0x2: FOOPAK") && s.contains("readme.txt:2: Engine"),
        "{s}"
    );
    let s = f
        .call("extract_strings", json!({"path": "game/data/main.bin"}))
        .unwrap();
    assert!(
        s.contains("version 1.2.3") && s.contains("(UTF-16)  wide text"),
        "{s}"
    );
    let b = f
        .call(
            "read_bytes",
            json!({"path": "game/data/main.bin", "offset": 2, "length": 6}),
        )
        .unwrap();
    assert!(
        b.contains("46 4f 4f 50 41 4b") && b.contains("FOOPAK"),
        "{b}"
    );
    assert!(
        f.call("read_file", json!({"path": "game/data/main.bin"}))
            .is_err()
            || cfg!(windows)
    );
}

#[test]
fn nothing_outside_the_two_folders_can_be_reached() {
    let f = fixture();
    fs::write(f.tmp.path().join("secret.txt"), "secret").unwrap();
    for p in [
        "/etc/hosts",
        "project/../secret.txt",
        "game//etc/hosts",
        "../secret.txt",
        "~/x",
        "secret.txt",
    ] {
        assert!(f.call("read_file", json!({"path": p})).is_err(), "{p}");
        assert!(
            f.call("write_file", json!({"path": p, "content": "x"}))
                .is_err(),
            "{p}"
        );
    }
    assert!(
        f.call(
            "write_file",
            json!({"path": "game/new.txt", "content": "x"})
        )
        .unwrap_err()
        .contains("read only")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(
            f.tmp.path().join("secret.txt"),
            f.project().join("link.txt"),
        )
        .unwrap();
        symlink(f.tmp.path(), f.project().join("out")).unwrap();
        symlink(f.game(), f.project().join("thegame")).unwrap();
        for p in ["project/link.txt", "project/out/secret.txt"] {
            assert!(f.call("read_file", json!({"path": p})).is_err(), "{p}");
            assert!(
                f.call("write_file", json!({"path": p, "content": "x"}))
                    .is_err(),
                "{p}"
            );
        }
        assert!(
            f.call(
                "write_file",
                json!({"path": "project/thegame/new.txt", "content": "x"})
            )
            .is_err()
        );
    }
    assert_eq!(
        fs::read_to_string(f.tmp.path().join("secret.txt")).unwrap(),
        "secret"
    );
    assert!(!f.game().join("new.txt").exists());
}

#[test]
fn edits_keep_the_old_copy_and_never_break_the_manifest() {
    let f = fixture();
    f.call(
        "write_file",
        json!({"path": "project/extra/a.cfg", "content": "x=1\ny=1\n"}),
    )
    .unwrap();
    assert!(
        f.call(
            "edit_file",
            json!({"path": "project/extra/a.cfg", "old_text": "1", "new_text": "2"})
        )
        .unwrap_err()
        .contains("2 times")
    );
    f.call(
        "edit_file",
        json!({"path": "project/extra/a.cfg", "old_text": "x=1", "new_text": "x=2"}),
    )
    .unwrap();
    assert_eq!(
        fs::read_to_string(f.project().join("extra/a.cfg")).unwrap(),
        "x=2\ny=1\n"
    );
    let old: Vec<_> = walkdir::WalkDir::new(f.project().join(".agent-backups"))
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .collect();
    assert_eq!(fs::read_to_string(old[0].path()).unwrap(), "x=1\ny=1\n");
    let before = fs::read(f.project().join("ptk.json")).unwrap();
    assert!(
        f.call(
            "write_file",
            json!({"path": "project/ptk.json", "content": "{"})
        )
        .is_err()
    );
    assert_eq!(fs::read(f.project().join("ptk.json")).unwrap(), before);
    assert!(
        f.call(
            "write_file",
            json!({"path": "project/.agent-backups/x", "content": ""})
        )
        .is_err()
    );
    assert!(
        ptk_core::pack::collect_project_files(&f.project())
            .unwrap()
            .iter()
            .all(|p| !p.contains("agent-backups"))
    );
}

#[cfg(unix)]
#[test]
fn commands_run_in_the_project_and_can_be_stopped() {
    let f = fixture();
    let run = |c: &str, t: u64| {
        f.call(
            "run_command",
            json!({"command": c, "reason": "test", "timeout_seconds": t}),
        )
    };
    let out = run("pwd; cat \"$GAME/readme.txt\"; echo ok > made.txt", 20).unwrap();
    assert!(
        out.starts_with("project\n") && out.contains("Engine: Foo 2"),
        "{out}"
    );
    assert!(f.project().join("made.txt").exists());
    assert!(
        run("echo why; exit 3", 20)
            .unwrap_err()
            .starts_with("exit code 3\nwhy")
    );
    let t = Instant::now();
    assert!(
        run("sleep 30 & sleep 30", 1)
            .unwrap_err()
            .contains("stopped after 1")
    );
    assert!(t.elapsed() < Duration::from_secs(10));
}

#[cfg(target_os = "macos")]
#[test]
fn commands_are_sandboxed_on_macos() {
    // Outside the temporary folder, where the sandbox allows writing.
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
    fs::create_dir_all(&base).unwrap();
    let tmp = tempfile::tempdir_in(&base).unwrap();
    let (project, game) = (tmp.path().join("p"), tmp.path().join("g"));
    fs::create_dir_all(&project).unwrap();
    fs::create_dir_all(&game).unwrap();
    let ws = Workspace::new(&project, Some(&game)).unwrap();
    let cmd = "echo a > in.txt; echo b > ../out.txt; echo c > \"$GAME/g.txt\"; /usr/bin/curl -s -m 3 http://1.1.1.1 && echo online; true";
    let call = Call::parse("run_command", &json!({"command": cmd, "reason": ""})).unwrap();
    let out = ws
        .run(&call, &AtomicBool::new(false), &mut |_| {})
        .unwrap()
        .text;
    assert!(project.join("in.txt").exists());
    assert!(
        !tmp.path().join("out.txt").exists() && !game.join("g.txt").exists(),
        "{out}"
    );
    assert!(!out.contains("online"));
}

// -- the loop ---------------------------------------------------------------

fn uses(name: &str, input: Value) -> BetaContentBlockParam {
    BetaToolUseBlockParam::builder()
        .id(format!("toolu_{name}"))
        .name(name)
        .input(input)
        .build()
        .into()
}

fn start(api: &MockHttpClient, f: &Fixture) -> (Agent, Receiver<Event>) {
    let (tx, rx) = channel();
    let agent = Agent::start(
        api.client(),
        f.ws.clone(),
        "claude-opus-5-5",
        "high",
        move |e| {
            let _ = tx.send(e);
        },
    );
    (agent, rx)
}

/// Events up to the end of the turn; `on` reacts to each.
fn until_done(rx: &Receiver<Event>, mut on: impl FnMut(&Event)) -> (Vec<Event>, End) {
    let mut seen = Vec::new();
    loop {
        let e = rx
            .recv_timeout(Duration::from_secs(20))
            .expect("the turn ends");
        on(&e);
        if let Event::Done(end) = e {
            return (seen, end);
        }
        seen.push(e);
    }
}

fn body(api: &MockHttpClient, i: usize) -> Value {
    api.requests()[i].json()
}

#[test]
fn a_turn_reads_asks_edits_and_finishes() {
    let f = fixture();
    let api = MockHttpClient::new();
    api.push_message_stream(BetaMessage::mock([
        uses("read_file", json!({"path": "game/readme.txt"})),
        uses(
            "write_file",
            json!({"path": "project/extra/fix.cfg", "content": "ok"}),
        ),
    ]));
    api.push_message_stream(BetaMessage::mock("All **done**."));
    let (agent, rx) = start(&api, &f);
    agent.send("fix it".into());
    let (events, end) = until_done(&rx, |e| {
        if let Event::Approval { id, risk, .. } = e {
            assert_eq!(*risk, Risk::Edit);
            assert!(!f.project().join("extra/fix.cfg").exists(), "asks first");
            agent.decide("some-older-card", false);
            agent.decide(id, true);
        }
    });
    assert_eq!(end, End::Finished);
    assert!(events.contains(&Event::Changed("extra/fix.cfg".into())));
    let text: String = events
        .iter()
        .filter_map(|e| {
            if let Event::Text(t) = e {
                Some(t.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(text, "All **done**.");
    assert_eq!(
        fs::read_to_string(f.project().join("extra/fix.cfg")).unwrap(),
        "ok"
    );

    let (first, second) = (body(&api, 0), body(&api, 1));
    assert_eq!(first["model"], "claude-opus-5-5");
    assert_eq!(first["fallbacks"], "default");
    assert_eq!(first["output_config"]["effort"], "high");
    assert_eq!(second["messages"].as_array().unwrap().len(), 3);
    assert_eq!(second["messages"][0], first["messages"][0], "append only");
    let results = second["messages"][2]["content"].as_array().unwrap();
    assert_eq!(results.len(), 2, "both results in one message");
    assert!(results[0].to_string().contains("Engine: Foo 2"));
    let home = f.tmp.path().canonicalize().unwrap();
    assert!(
        !second.to_string().contains(&*home.to_string_lossy()),
        "no real paths are sent"
    );
}

#[test]
fn declined_and_read_only_changes_do_not_happen() {
    let f = fixture();
    let api = MockHttpClient::new();
    let write = || {
        BetaMessage::mock([uses(
            "write_file",
            json!({"path": "project/extra/no.cfg", "content": "x"}),
        )])
    };
    for _ in 0..2 {
        api.push_message_stream(write());
        api.push_message_stream(BetaMessage::mock("fine"));
    }
    let (agent, rx) = start(&api, &f);
    agent.send("a".into());
    let (_, end) = until_done(&rx, |e| {
        if let Event::Approval { id, .. } = e {
            agent.decide(id, false);
        }
    });
    assert_eq!(end, End::Finished);
    assert!(body(&api, 1).to_string().contains("declined"));
    agent.set_mode(Mode::ReadOnly);
    agent.send("b".into());
    let (events, _) = until_done(&rx, |_| {});
    assert!(!events.iter().any(|e| matches!(e, Event::Approval { .. })));
    assert!(body(&api, 3).to_string().contains("read-only mode"));
    assert!(!f.project().join("extra/no.cfg").exists());
}

#[test]
fn auto_edits_still_asks_for_commands_and_stop_ends_the_wait() {
    let f = fixture();
    let api = MockHttpClient::new();
    api.push_message_stream(BetaMessage::mock([
        uses(
            "write_file",
            json!({"path": "project/extra/yes.cfg", "content": "x"}),
        ),
        uses(
            "run_command",
            json!({"command": "echo no > ran.txt", "reason": "try"}),
        ),
    ]));
    api.push_message_stream(BetaMessage::mock("continuing"));
    let (agent, rx) = start(&api, &f);
    agent.set_mode(Mode::AutoEdits);
    agent.send("go".into());
    let mut asked = Vec::new();
    let (_, end) = until_done(&rx, |e| {
        if let Event::Approval { risk, .. } = e {
            asked.push(*risk);
            agent.stop();
        }
    });
    assert_eq!((end, asked), (End::Stopped, vec![Risk::Run]));
    assert!(f.project().join("extra/yes.cfg").exists());
    assert!(!f.project().join("ran.txt").exists());
    // Every call got a result, so the conversation goes on.
    agent.send("go on".into());
    assert_eq!(until_done(&rx, |_| {}).1, End::Finished);
    assert_eq!(
        body(&api, 1)["messages"][2]["content"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn errors_are_explained_and_bad_tool_calls_go_back_to_the_model() {
    let f = fixture();
    let api = MockHttpClient::new();
    api.push_api_error(
        401,
        anthropic::ErrorType::Authentication,
        "invalid x-api-key",
    );
    api.push_message_stream(BetaMessage::mock([
        uses("read_file", json!({"file": "x"})),
        uses("format_disk", json!({})),
    ]));
    api.push_message_stream(BetaMessage::mock("ok"));
    let (agent, rx) = start(&api, &f);
    agent.send("hi".into());
    let End::Failed(e) = until_done(&rx, |_| {}).1 else {
        panic!()
    };
    assert!(e.contains("key or sign-in"), "{e}");
    agent.send("again".into());
    assert_eq!(until_done(&rx, |_| {}).1, End::Finished);
    let sent = body(&api, api.requests().len() - 1).to_string();
    assert!(sent.contains("invalid input") && sent.contains("no tool named format_disk"));
}

#[test]
fn a_refused_message_is_left_out_and_fallback_replies_are_cleaned() {
    let f = fixture();
    let api = MockHttpClient::new();
    let mut refused = BetaMessage::mock("no");
    refused.stop_reason = Some(anthropic::types::beta::messages::BetaStopReason::Refusal);
    api.push_message_stream(&refused);
    let mixed: BetaMessage = {
        let mut v = serde_json::to_value(BetaMessage::mock([
            uses("read_file", json!({"path": "game/readme.txt"})),
            BetaContentBlockParam::text("answer"),
        ]))
        .unwrap();
        let fallback = json!({"type": "fallback", "from": {"model": "claude-opus-5-5"}, "to": {"model": "claude-opus-4-8"}, "trigger": {"type": "refusal", "category": "cyber"}});
        v["content"].as_array_mut().unwrap().insert(1, fallback);
        v["stop_reason"] = json!("end_turn");
        serde_json::from_value(v).unwrap()
    };
    api.push_message_stream(&mixed);
    api.push_message_stream(BetaMessage::mock("last"));
    let (agent, rx) = start(&api, &f);
    agent.send("first".into());
    assert!(matches!(until_done(&rx, |_| {}).1, End::Failed(e) if e.contains("declined")));
    agent.send("second".into());
    assert_eq!(until_done(&rx, |_| {}).1, End::Finished);
    assert!(!body(&api, 1)["messages"].to_string().contains("first"));
    agent.send("third".into());
    until_done(&rx, |_| {});
    let reply = &body(&api, 2)["messages"][1]["content"];
    let kinds: Vec<_> = reply
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["type"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["fallback", "text"]);
}
