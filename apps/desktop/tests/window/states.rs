use std::{
    sync::{atomic::Ordering::Relaxed, mpsc},
    thread::{self, sleep},
    time::{Duration, Instant},
};

use meshnet_desktop::CannotStart;
use meshnet_telemetry::Command;
use serde_json::{Value, json};

use crate::{
    fake::{self, Fake, START, STARTS, at_home, club, home, no_space, peer, state, status},
    page::{Page, Wish},
};

const FINGERPRINT: &str = "0bfc-3b74-63db-366b-49de";
const KEY: &str =
    "mesh.example.org/AQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAgICAgICAgICAgICAgICAquv2cs";

type Part = (&'static str, fn(&Test));

/// Each has a window of its own, and takes about as long as the others.
pub const GROUPS: [&[Part]; 6] = [
    &[
        ("without a service", without_a_service),
        ("joining", joining),
    ],
    &[
        ("every phase", every_phase),
        ("devices and what is wrong", devices),
    ],
    &[("several spaces", several_spaces), ("refusals", refusals)],
    &[
        ("whatever people paste", pasting),
        ("clicking twice, and no mouse", hasty),
        ("names from an attacker", attacker),
    ],
    &[("nothing to go by", without_a_space)],
    &[
        ("a window that nobody sees", hidden),
        ("a service that is slow or gone", slow_or_gone),
    ],
];

pub fn check(page: &Page, group: usize) {
    let fake = Fake::new();
    let test = Test { page, fake: &fake };
    page.shows(&["MeshNet"]);
    page.believe_it_is_seen(true);
    while page.evaluate("document.getElementById('language')?.textContent || null") == Value::Null {
        sleep(Duration::from_millis(50));
    }
    if group == 0 {
        // The first language is the one of whoever runs this.
        let language = page.evaluate("navigator.language");
        println!("the language of this system is {language}");
        page.speak("zh");
        page.reload();
        // It remembers what somebody has chosen.
        page.shows(&["正在启动 MeshNet"]);
    } else {
        fake.run();
    }
    page.speak("en");
    for (name, part) in GROUPS[group] {
        let start = Instant::now();
        part(&test);
        page.leaves_the_keyboard_alone();
        println!("ok  {name}, {:.1} s", start.elapsed().as_secs_f32());
    }
}

pub struct Test<'a> {
    page: &'a Page,
    fake: &'a Fake,
}

impl Test<'_> {
    /// Both languages, each with a picture, and English again at the end.
    fn both(&self, picture: &str, english: &[&str], chinese: &[&str]) {
        self.page.shows(english);
        self.page.picture(&format!("{picture}-en"));
        self.page.press("中文");
        self.page.shows(chinese);
        self.page.picture(&format!("{picture}-zh"));
        self.page.press("English");
        self.page.shows(english);
    }

    /// From now on nobody has a good answer for the window.
    fn stops_saying_connected(&self) {
        let start = Instant::now();
        while self.page.text().contains("Connected") {
            let old = start.elapsed();
            assert!(
                old < Duration::from_secs(5),
                "it still says so after {old:?}"
            );
            sleep(Duration::from_millis(50));
        }
        println!(
            "    \"Connected\" ends after {:.1} s",
            start.elapsed().as_secs_f32()
        );
    }

    fn commands(&self, expected: &[Command]) {
        let start = Instant::now();
        let mut commands = Vec::new();
        while commands.len() < expected.len() && start.elapsed() < Duration::from_secs(5) {
            commands.extend(self.fake.commands());
            sleep(Duration::from_millis(20));
        }
        assert!(
            commands == expected,
            "{commands:?} in place of {expected:?}"
        );
    }
}

fn direct() -> Value {
    json!({ "kind": "direct", "address": "192.0.2.7:41000" })
}

fn relay() -> Value {
    json!({ "kind": "relay" })
}

fn relay_works() -> Value {
    json!({ "address": "192.0.2.1:28080", "state": "connected", "for_seconds": 9 })
}

fn some_devices() -> Vec<Value> {
    vec![
        peer("server", 3, relay(), json!(131.4), json!(2)),
        peer("laptop", 4, direct(), json!(0.677), json!(1)),
        peer("old-phone", 5, relay(), Value::Null, json!(7260)),
        peer("new-tablet", 6, Value::Null, Value::Null, Value::Null),
    ]
}

/// The first start of all: nothing is there, and the window tries to change that by itself.
fn without_a_service(test: &Test) {
    let Test { page, fake } = test;
    STARTS.store(0, Relaxed);
    page.reload();
    page.speak("en");
    test.both("01-starting", &["Starting MeshNet"], &["正在启动 MeshNet"]);
    assert_eq!(
        STARTS.load(Relaxed),
        1,
        "it starts the service by itself, once"
    );
    // It tries for a while before it says that something is wrong.
    let start = Instant::now();
    while page.text().contains("Starting MeshNet") {
        assert!(start.elapsed() < Duration::from_secs(20));
        sleep(Duration::from_millis(200));
    }
    assert!(
        start.elapsed() > Duration::from_secs(10),
        "it gave up too early"
    );
    page.shows(&["The service does not run"]);
    assert_eq!(STARTS.load(Relaxed), 1);

    for (picture, result, english, chinese) in [
        (
            "02-not-installed",
            CannotStart::NotInstalled,
            "MeshNet is not installed completely",
            "MeshNet 没有安装完整",
        ),
        (
            "03-not-running",
            CannotStart::Failed("Access is denied. (os error 5)".into()),
            "Access is denied. (os error 5)",
            "后台服务没有运行",
        ),
        (
            "04-no-permission",
            CannotStart::Cancelled,
            "Nobody gave the permission",
            "没有得到许可",
        ),
    ] {
        *START.lock().unwrap() = Err(result.clone());
        if page.text().contains("Press “Start”") {
            page.press("Start");
        } else {
            // It is not installed, and there is nothing to press. As if opened again.
            page.reload();
            page.speak("en");
        }
        test.both(picture, &[english], &[chinese]);
        // Our own words for it are enough.
        if result == CannotStart::Cancelled {
            page.shows_not(&["The system says"]);
        }
        if result == CannotStart::NotInstalled {
            page.shows_not(&["Press"]);
            *START.lock().unwrap() = Err(CannotStart::Cancelled);
            page.reload();
            page.speak("en");
            page.shows(&["Nobody gave the permission"]);
        }
    }
    // Whoever started it, the window goes on as soon as it is there.
    fake.run();
    page.shows(&["Join a space"]);
    *START.lock().unwrap() = Ok(());
}

fn joining(test: &Test) {
    let Test { page, fake } = test;
    fake.say(no_space());
    let trust = "Whoever runs a space decides what its devices may reach on this computer.";
    test.both(
        "05-no-space",
        &[
            "Join a space",
            "Key of the space",
            "Name of this computer",
            trust,
        ],
        &["加入空间", "空间密钥", "这台电脑的名称", "空间的管理员决定"],
    );
    assert_eq!(
        page.evaluate("document.getElementById('device_name').value"),
        "office-pc"
    );
    fake.commands();

    // What is half written survives that the window looks again each second.
    page.write("key", "half a k");
    sleep(Duration::from_millis(2500));
    assert_eq!(
        page.evaluate("document.getElementById('key').value"),
        "half a k"
    );

    // An empty field is not sent.
    page.write("key", "");
    page.press("Join");
    page.shows(&["Paste the key of the space first"]);
    test.commands(&[]);

    // The whole command, broken in two by a mail program, is as good as the key.
    let (first, second) = KEY.split_at(40);
    page.write("key", &format!(" meshnet join {first}\r\n  {second} "));
    page.write("device_name", "desk");
    fake.say(at_home(
        "connecting",
        json!({ "space": club(), "spaces": [club()] }),
    ));
    page.press("Join");
    test.commands(&[Command::Join {
        key: KEY.into(),
        name: Some("desk".into()),
    }]);
    test.both(
        "06-connecting",
        &["Connecting to club.example.org:8443", "Asking its server"],
        &["正在连接 club.example.org:8443"],
    );
    fake.say(at_home(
        "connecting",
        json!({ "why": "cannot reach mesh.example.org:443: no such host" }),
    ));
    test.both(
        "07-connecting-trouble",
        &[
            "Connecting to home",
            "tries again by itself",
            "no such host",
        ],
        &["正在连接 home", "会自动重试", "no such host"],
    );
    fake.say(at_home(
        "waiting",
        json!({ "why": "the admin has to approve this device" }),
    ));
    test.both(
        "08-waiting",
        &[
            "Waiting for approval",
            "The admin of home",
            FINGERPRINT,
            "connects by itself",
        ],
        &["等待批准", FINGERPRINT, "批准后会自动连接"],
    );
    // This can last for days, and whatever moves costs power all the time.
    assert_eq!(page.evaluate("document.getAnimations().length"), 0);
    let size = page
        .evaluate("parseFloat(getComputedStyle(document.querySelector('.fingerprint')).fontSize)");
    assert!(size.as_f64().unwrap() > 20.0, "large enough to compare");
    // Nobody presses anything.
    fake.say(at_home(
        "connected",
        json!({ "status": status(vec![], relay_works(), json!([])) }),
    ));
    page.shows(&["Connected"]);
}

fn every_phase(test: &Test) {
    let Test { page, fake } = test;
    // The document comes a moment later.
    fake.say(at_home("connected", json!({})));
    page.shows(&["Connected", "office-pc", "home"]);
    page.shows_not(&["Other devices"]);
    fake.commands();

    let connected = |peers| {
        at_home(
            "connected",
            json!({ "status": status(peers, relay_works(), json!([])) }),
        )
    };
    fake.say(connected(vec![]));
    test.both(
        "09-connected-alone",
        &[
            "Connected",
            "office-pc-2",
            "10.77.0.2",
            "home",
            "None yet",
            "in the background",
        ],
        &[
            "已连接",
            "office-pc-2",
            "10.77.0.2",
            "还没有",
            "在后台继续运行",
        ],
    );
    // Whoever does this over remote desktop is locked out. So it says that first.
    page.press("Pause");
    page.shows(&["Pause MeshNet?", "you are cut off"]);
    page.picture("28-pause-en");
    page.press("Cancel");
    test.commands(&[]);
    page.press("Pause");
    page.press("Pause");
    test.commands(&[Command::Pause]);

    fake.say(at_home("paused", json!({})));
    test.both(
        "10-paused",
        &["Paused", "After a restart"],
        &["已暂停", "电脑重启后"],
    );
    page.shows_not(&["Other devices"]);
    page.press("Resume");
    test.commands(&[Command::Resume]);

    fake.say(at_home("cut_off", json!({ "why": "the lease ended" })));
    test.both(
        "11-cut-off",
        &[
            "Lost contact with the server",
            "The server of home",
            "tell the admin",
        ],
        &["与服务器失去联系", "告诉管理员"],
    );
    fake.say(at_home("refused", json!({ "why": "removed" })));
    test.both(
        "12-refused",
        &[
            "The admin has not let this computer in",
            FINGERPRINT,
            "asks again each minute",
        ],
        &["管理员没有允许这台电脑加入", FINGERPRINT],
    );
    fake.say(at_home(
        "failed",
        json!({ "why": "10.77.0.0/24 is already in use on card eth0" }),
    ));
    test.both(
        "13-failed",
        &[
            "Something on this computer is in the way",
            "already in use on card eth0",
        ],
        &["这台电脑上有问题", "already in use on card eth0"],
    );
    fake.say(at_home("hibernating", json!({ "why": "the moon is full" })));
    test.both(
        "14-unknown-phase",
        &["There is a problem", "the moon is full"],
        &["出现问题", "the moon is full"],
    );

    // Somebody who may only look sees everything, and no button that would be refused.
    fake.say(state(json!({ "may_change": false })));
    test.both("15-look-only-no-space", &["may only look"], &["只能查看"]);
    page.shows_not(&["Key of the space"]);
    let mut looks = connected(some_devices());
    looks["may_change"] = json!(false);
    fake.say(looks);
    test.both(
        "16-look-only",
        &["may only look", "laptop"],
        &["只能查看", "laptop"],
    );
    page.shows_not(&["Pause", "Remove", "Join another space"]);
}

fn devices(test: &Test) {
    let Test { page, fake } = test;
    fake.say(at_home(
        "connected",
        json!({ "status": status(some_devices(), relay_works(), json!([])) }),
    ));
    test.both(
        "17-connected",
        &[
            "laptop\nOnline · directly connected · very fast (1 ms)",
            "server\nOnline · through the relay · a bit slow (131 ms)",
            "old-phone\nOffline · last seen 2 h ago",
            "new-tablet\nOffline · not seen yet",
        ],
        &[
            "在线 · 直接连接 · 非常快（1 毫秒）",
            "在线 · 经中继转发 · 有点慢（131 毫秒）",
            "离线 · 2 小时前有联系",
            "离线 · 还没有联系过",
        ],
    );
    let order = page
        .evaluate("[...document.querySelectorAll('#devices strong')].map((e) => e.textContent)");
    assert_eq!(
        order,
        json!(["laptop", "server", "new-tablet", "old-phone"]),
        "who is there first"
    );

    // The button is still the same one after the next look, or a click could miss it.
    page.evaluate(
        "void (window.before = document.querySelector('#device-10\\\\.77\\\\.0\\\\.4 button'))",
    );
    let mut later = some_devices();
    later[1]["round_trip_ms"] = json!(24.2);
    fake.say(at_home(
        "connected",
        json!({ "status": status(later, relay_works(), json!([])) }),
    ));
    page.shows(&["fast (24 ms)"]);
    let same = "window.before === document.querySelector('#device-10\\\\.77\\\\.0\\\\.4 button')";
    assert_eq!(page.evaluate(same), true);

    let relay = json!({
        "address": "192.0.2.1:28080", "state": "not_connected", "for_seconds": 40,
        "problem": { "kind": "unreachable", "text": "cannot connect: refused" },
    });
    let clashes = json!([
        { "network": "10.77.0.0/25", "interface": "eth0", "overlap": "inside_ours" },
        { "network": "10.0.0.0/8", "interface": null, "overlap": "around_ours" },
    ]);
    fake.say(at_home(
        "connected",
        json!({ "status": status(some_devices(), relay, clashes) }),
    ));
    test.both(
        "18-worth-knowing",
        &[
            "Worth knowing",
            "The relay cannot be used: it cannot be reached.",
            "10.77.0.0/25 (eth0)",
            "10.0.0.0/8 (several connections)",
        ],
        &[
            "需要留意",
            "中继暂时不能用：连不上。",
            "10.77.0.0/25（eth0）",
            "10.0.0.0/8（多个连接）",
        ],
    );
}

fn several_spaces(test: &Test) {
    let Test { page, fake } = test;
    let connected = status(some_devices(), relay_works(), json!([]));
    let work =
        json!({ "id": "0303030303030303", "name": "work", "server": "work.example.org:443" });
    let spaces = json!([home(), club(), work]);
    fake.say(at_home(
        "connected",
        json!({ "status": connected, "spaces": spaces }),
    ));
    test.both(
        "19-several-spaces",
        &[
            "mesh.example.org · in use",
            "club.example.org:8443",
            "work",
            "remembers the others",
        ],
        &["mesh.example.org · 使用中", "切换"],
    );
    fake.commands();
    // The last button with this text belongs to the last space, and then to the question.
    page.press("Switch to it");
    page.shows(&["Switch to work?", "it leaves home"]);
    page.picture("29-switch-en");
    test.commands(&[]);
    page.press("Switch to it");
    test.commands(&[Command::Use {
        space: "0303030303030303".into(),
    }]);

    // The new one waits, and the old one stays in use.
    let next = json!({
        "space": club(), "phase": "waiting", "for_seconds": 4,
        "why": "the admin has to approve this device",
    });
    fake.say(at_home(
        "connected",
        json!({ "status": connected, "spaces": [home(), club()], "joining": next }),
    ));
    test.both(
        "20-one-comes-next",
        &[
            "Next: club.example.org:8443",
            FINGERPRINT,
            "home stays in use",
            "comes next",
            "Connected",
        ],
        &[
            "即将切换到 club.example.org:8443",
            "会继续使用 home",
            "等待切换",
            "已连接",
        ],
    );
    page.press("Cancel");
    test.commands(&[Command::Use {
        space: "0101010101010101".into(),
    }]);

    // One more, which can also be given up before it was sent.
    fake.say(at_home("connected", json!({ "status": connected })));
    page.shows_not(&["Key of the space"]);
    page.press("Join another space");
    test.both(
        "21-join-another",
        &["Key of the space", "it takes the place of home"],
        &["空间密钥", "加入另一个空间"],
    );
    page.press("Cancel");
    page.shows_not(&["Key of the space"]);
    page.press("Join another space");
    assert_eq!(
        page.evaluate("document.activeElement?.id"),
        "key",
        "ready to paste"
    );
    page.write("key", KEY);
    page.press("Join");
    test.commands(&[Command::Join {
        key: KEY.into(),
        name: Some("office-pc".into()),
    }]);
    page.shows_not(&["Key of the space"]);

    // Removing one takes a question, and the answer "no" is the one that is easy to give.
    page.press("Remove");
    page.shows(&[
        "Remove home?",
        "From now on",
        "The admin still sees this computer",
    ]);
    page.picture("22-remove-en");
    assert_eq!(
        page.evaluate("document.activeElement?.textContent"),
        "Cancel"
    );
    page.press("Cancel");
    test.commands(&[]);
    page.press("中文");
    page.press("移除");
    page.shows(&["移除 home？", "会立即断开"]);
    page.picture("22-remove-zh");
    page.press("移除");
    test.commands(&[Command::Leave {
        space: Some("0101010101010101".into()),
    }]);
    page.press("English");

    // Left, but another one is remembered: both ways are open.
    fake.say(state(json!({ "spaces": [club()] })));
    test.both(
        "23-left-one",
        &["Join a space", "Spaces", "Switch to it"],
        &["加入空间", "切换"],
    );
    // Nothing ends by that, so there is nothing to ask.
    page.press("Switch to it");
    test.commands(&[Command::Use {
        space: "0202020202020202".into(),
    }]);

    // The next space can be in trouble too, and the one in use does not always work.
    let next = |phase| json!({ "space": club(), "phase": phase, "for_seconds": 4, "why": "10.77.0.0/24 is in use" });
    fake.say(at_home(
        "paused",
        json!({ "spaces": [home(), club()], "joining": next("failed") }),
    ));
    test.both(
        "30-next-one-fails",
        &[
            "Something on this computer is in the way",
            "It takes the place of home",
            "is in use",
        ],
        &["这台电脑上有问题", "会取代 home"],
    );
    page.shows_not(&["stays in use"]);
    fake.say(at_home(
        "connected",
        json!({ "spaces": [home(), club()], "joining": next("asleep") }),
    ));
    page.shows(&["There is a problem", "home stays in use"]);
}

fn refusals(test: &Test) {
    let Test { page, fake } = test;
    let half = &KEY[..KEY.len() - 10];
    fake.say(no_space());
    page.shows(&["Join a space"]);
    page.write("key", half);
    fake.refuse(Some("bad_key"));
    page.press("Join");
    test.both(
        "24-bad-key",
        &["This is not a complete key"],
        &["密钥不完整或有误"],
    );
    assert_eq!(
        page.evaluate("document.getElementById('key').value"),
        half,
        "whoever made a mistake can repair it"
    );
    fake.refuse(Some("failed"));
    page.press("Join");
    test.both(
        "25-not-saved",
        &["could not be saved: the disk is full"],
        &["无法保存：the disk is full"],
    );
    for (kind, word) in [
        ("bad_name", "This name does not work"),
        ("not_allowed", "This login may only look."),
        ("not_understood", "do not fit together"),
    ] {
        fake.refuse(Some(kind));
        page.press("Join");
        page.shows(&[word]);
    }
    fake.refuse(None);
    page.press("Join");
    page.shows_not(&["do not fit together"]);
    // With another space in use the form is far down, and the words are there too.
    fake.say(at_home("paused", json!({})));
    page.shows(&["Paused"]);
    page.press("Join another space");
    page.write("key", half);
    fake.refuse(Some("bad_key"));
    page.press("Join");
    page.shows(&["This is not a complete key"]);
    assert_eq!(
        page.evaluate("Boolean(document.querySelector('form #message'))"),
        true
    );
    fake.refuse(None);
    page.press("Cancel");
    page.shows_not(&["This is not a complete key", "Key of the space"]);
    fake.commands();
}

/// About one question a second while somebody can see the window, and none otherwise.
fn hidden(test: &Test) {
    let Test { page, fake } = test;
    fake.say(at_home(
        "connected",
        json!({ "status": status(some_devices(), relay_works(), json!([])) }),
    ));
    page.shows(&["laptop"]);
    let looks_in = |seconds| {
        let start = Instant::now();
        sleep(Duration::from_secs(seconds));
        fake.looks_since(start)
    };
    let visible = looks_in(5);
    assert!((3..=6).contains(&visible), "{visible} in 5 seconds");
    page.believe_it_is_seen(false);
    page.wish(Wish::Minimize(true));
    // The web view of macOS needs more than a second to notice.
    sleep(Duration::from_secs(3));
    let minimized = looks_in(4);
    // The service hangs since then. What the window knew is hours old, for all it can tell.
    fake.wait_before_each_answer(Duration::from_secs(3));
    page.wish(Wish::Minimize(false));
    page.believe_it_is_seen(true);
    page.shows(&["Asking the service"]);
    let text = page.text();
    assert!(
        !text.contains("Connected") && !text.contains("laptop"),
        "{text}"
    );
    fake.wait_before_each_answer(Duration::ZERO);
    page.shows(&["Connected", "laptop"]);
    let again = looks_in(4);
    println!(
        "    looks: {visible} in 5 s, {minimized} in 4 s minimized, {again} in 4 s after that"
    );
    assert_eq!(minimized, 0);
    assert!(again >= 2);
}

fn slow_or_gone(test: &Test) {
    let Test { page, fake } = test;
    fake.say(at_home(
        "connected",
        json!({ "status": status(some_devices(), relay_works(), json!([])) }),
    ));
    page.shows(&["laptop"]);
    // It takes longer than anybody waits for it.
    fake.wait_before_each_answer(Duration::from_secs(9));
    let (start, mut slowest) = (Instant::now(), Duration::ZERO);
    test.stops_saying_connected();
    while !page.text().contains("The service does not answer") {
        assert!(start.elapsed() < Duration::from_secs(15));
        let question = Instant::now();
        page.evaluate("1 + 1");
        slowest = slowest.max(question.elapsed());
        sleep(Duration::from_millis(20));
    }
    println!("    the window answered within {} ms", slowest.as_millis());
    assert!(
        slowest < Duration::from_millis(500),
        "the window waits for the service"
    );
    test.both(
        "26-silent",
        &["The service does not answer"],
        &["后台服务没有响应"],
    );
    fake.wait_before_each_answer(Duration::ZERO);
    page.shows(&["laptop"]);

    // Failures of different kinds, one after the other, are no news about the connection.
    let (stop, stopped) = mpsc::channel::<()>();
    thread::scope(|scope| {
        scope.spawn(move || {
            fake.wait_before_each_answer(Duration::from_secs(9));
            loop {
                fake.end();
                if stopped.recv_timeout(Duration::from_millis(1200)).is_ok() {
                    break;
                }
                fake.run();
                if stopped.recv_timeout(Duration::from_millis(1200)).is_ok() {
                    break;
                }
            }
            fake.end();
        });
        test.stops_saying_connected();
        for _ in 0..40 {
            assert!(
                !page.text().contains("Connected"),
                "it is back without an answer"
            );
            sleep(Duration::from_millis(100));
        }
        stop.send(()).unwrap();
    });
    fake.wait_before_each_answer(Duration::ZERO);

    // It has ended, and nobody starts it. So the window does not say that somebody does.
    let starts = STARTS.load(Relaxed);
    page.shows(&["The service does not run", "During an update", "Start"]);
    page.shows_not(&["Starting MeshNet"]);
    assert_eq!(STARTS.load(Relaxed), starts, "it was probably meant to end");
    page.press("Start");
    page.shows(&["Starting MeshNet"]);
    while STARTS.load(Relaxed) == starts {
        sleep(Duration::from_millis(10));
    }
    fake.run();
    page.shows(&["laptop"]);

    // A click that nobody has answered. When the service is back, the window shows how it is.
    page.press("Pause");
    page.settles();
    fake.end();
    page.press("Pause");
    page.shows(&["not clear whether this was done"]);
    fake.run();
    page.shows(&["laptop"]);
    page.shows_not(&["not clear whether this was done"]);

    // Half a key waits, too, and so does the place where somebody types.
    fake.say(no_space());
    page.shows(&["Join a space"]);
    page.write("key", "mesh.example.org/AQ and");
    page.evaluate("void document.getElementById('key').focus()");
    fake.end();
    page.shows(&["The service does not run"]);
    page.shows_not(&["Key of the space"]);
    fake.run();
    page.shows(&["Key of the space"]);
    let field = page.evaluate("[document.getElementById('key').value, document.activeElement.id]");
    assert_eq!(field, json!(["mesh.example.org/AQ and", "key"]));
    fake.commands();
}

/// People do not copy exactly the key, and what they paste around it is no mistake.
fn pasting(test: &Test) {
    let Test { page, fake } = test;
    fake.say(no_space());
    page.shows(&["Join a space"]);
    fake.commands();
    // So that each one is only looked at, and the form stays.
    fake.refuse(Some("bad_key"));
    let hex = "01".repeat(32);
    let line = format!("https://mesh.example.org:443#{hex},sha256:{hex},sha256:{hex}");
    let (first, second) = KEY.split_at(40);
    let cut = &KEY[..KEY.len() - 10];
    let (from, to) = line.split_at(76);
    page.write("device_name", "Office-PC");
    for (pasted, key) in [
        (format!("“{KEY}”"), KEY),
        (format!("\"{KEY}\""), KEY),
        (format!("{KEY}."), KEY),
        (format!("密钥：{KEY}。"), KEY),
        (format!("Hi,\nthe key is {KEY}, see you there.\nAnn"), KEY),
        (format!("$ sudo meshnet join {KEY} --name desk"), KEY),
        (format!("meshnet.exe join '{KEY}'"), KEY),
        (format!("> Ann wrote:\n> {first}\n> {second}\n> Bye"), KEY),
        (format!("{first}\u{200b}{second}\u{feff}\u{a0}"), KEY),
        (format!("{KEY}\n{KEY}"), KEY),
        (format!("the line: '{from}\n{to}' and more"), &line),
        // What people send beside it. These links begin like a key.
        (format!("下载：https://example.org/About 密钥：{KEY}"), KEY),
        (format!("{KEY} https://example.org/Access/FAQ"), KEY),
        // One that has lost its end is a key, too. The service says what is wrong with it.
        (format!("key: {cut} thanks"), cut),
    ] {
        page.write("key", &pasted);
        page.press("Join");
        // As it is written in the contract, whatever this computer is called.
        test.commands(&[Command::Join {
            key: key.into(),
            name: Some("office-pc".into()),
        }]);
    }
    let other = KEY.replace("mesh.", "club.");
    for (pasted, word) in [
        ("hello".to_owned(), "There is no complete key in this"),
        (
            "https://mesh.example.org/download/MeshNet-Setup.exe".into(),
            "There is no complete key",
        ),
        (format!("key: {first} thanks"), "There is no complete key"),
        ("x".repeat(5000), "There is no complete key in this"),
        // Perhaps there is another one further down, which nobody would hear about.
        (
            format!("{KEY} {}", "x".repeat(5000)),
            "This text is too long",
        ),
        (format!("{KEY} or {other}"), "more than one key"),
        ("  ".into(), "Paste the key of the space first"),
    ] {
        page.write("key", &pasted);
        page.press("Join");
        page.shows(&[word]);
        test.commands(&[]);
    }
    page.write("key", KEY);
    page.write("device_name", " ");
    page.press("Join");
    page.shows(&["Give this computer a name"]);
    test.commands(&[]);
    assert_eq!(page.evaluate("document.activeElement.id"), "device_name");
    page.write("device_name", "office-pc");
    fake.refuse(None);
}

/// The second half of a double click hits what the first half has brought.
fn hasty(test: &Test) {
    let Test { page, fake } = test;
    let connected = at_home(
        "connected",
        json!({ "status": status(some_devices(), relay_works(), json!([])), "spaces": [home(), club()] }),
    );
    fake.say(connected.clone());
    page.shows(&["laptop"]);
    let is_open = "document.getElementById('question').open";
    let second_click = |button: &str| {
        page.evaluate(&format!(
            "void [...document.querySelectorAll('#question button')].find((b) => b.textContent === '{button}')
               .dispatchEvent(new MouseEvent('click', {{ detail: 2, bubbles: true, cancelable: true }}))"
        ));
    };
    page.press("Remove");
    for button in ["Remove", "Cancel"] {
        page.press_at_once(button);
        assert_eq!(page.evaluate(is_open), true, "{button} at once");
    }
    // Also where somebody has set the double click to be very slow.
    page.settles();
    second_click("Remove");
    assert_eq!(page.evaluate(is_open), true);
    test.commands(&[]);
    page.press("Remove");
    test.commands(&[Command::Leave {
        space: Some("0202020202020202".into()),
    }]);

    // Impatient people press Enter until something happens, and as soon as there is a form.
    fake.say(no_space());
    page.shows(&["Join a space"]);
    fake.commands();
    page.write("key", KEY);
    fake.wait_before_each_answer(Duration::from_millis(400));
    page.evaluate(
        "void ['', '', ''].forEach(() => document.getElementById('key')
           .dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true })))",
    );
    sleep(Duration::from_millis(1500));
    assert_eq!(fake.commands().len(), 1);
    fake.wait_before_each_answer(Duration::ZERO);

    // Without a mouse, one must not begin at the top after each step.
    fake.say(connected);
    page.shows(&["laptop"]);
    page.settles();
    // Nobody's clipboard is touched.
    page.evaluate(
        "void (window.copied = [], document.execCommand = () =>
           window.copied.push(document.activeElement.value) > 0)",
    );
    let copy = "document.querySelector('#device-10\\\\.77\\\\.0\\\\.4 button')";
    page.evaluate(&format!("void ({copy}.focus(), {copy}.click())"));
    page.shows(&["Copied"]);
    assert_eq!(page.evaluate("window.copied"), json!(["10.77.0.4"]));
    assert_eq!(
        page.evaluate(&format!("document.activeElement === {copy}")),
        true
    );
    let has_keyboard = |button: &str| {
        let start = Instant::now();
        while page.evaluate("document.activeElement.textContent") != button {
            assert!(start.elapsed() < Duration::from_secs(3), "not {button}");
            sleep(Duration::from_millis(50));
        }
    };
    page.evaluate("void document.querySelector('#state .buttons button').focus()");
    has_keyboard("Pause");
    page.press("Pause");
    fake.say(at_home("paused", json!({})));
    page.press("Pause");
    // Its button has gone. The heading says what is there now, and Enter does nothing on it.
    has_keyboard("Paused");
    fake.commands();
}

/// The service cannot read its own list, or this window has a mistake. Whatever happens, no old
/// state stays on the screen, and the window goes on asking.
fn without_a_space(test: &Test) {
    let Test { page, fake } = test;
    let connected = at_home(
        "connected",
        json!({ "status": status(some_devices(), relay_works(), json!([])) }),
    );
    let phases = [
        ("failed", "MeshNet cannot use its own files"),
        ("connecting", "Connecting to the space"),
        ("waiting", "Waiting for approval"),
        ("connected", "Connected"),
        ("paused", "Paused"),
        ("cut_off", "Lost contact"),
        ("refused", "has not let this computer in"),
        ("asleep", "There is a problem"),
    ];
    for (phase, words) in phases {
        fake.say(connected.clone());
        page.shows(&["laptop"]);
        fake.say(state(
            json!({ "phase": phase, "why": "spaces.json is damaged at line 3" }),
        ));
        page.shows(&[words]);
        page.shows_not(&["laptop", "This window has a problem"]);
    }
    fake.say(state(
        json!({ "phase": "failed", "why": "spaces.json is damaged at line 3" }),
    ));
    test.both(
        "31-no-list",
        &["cannot use its own files", "spaces.json is damaged"],
        &["无法使用保存在这台电脑上的文件", "spaces.json is damaged"],
    );

    page.evaluate(
        "void (window.right = String.prototype.localeCompare,
           String.prototype.localeCompare = () => { throw new Error('a mistake of ours') })",
    );
    fake.say(connected);
    test.both(
        "32-broken",
        &["This window has a problem", "a mistake of ours"],
        &["本窗口出现问题", "a mistake of ours"],
    );
    page.shows_not(&["Connected"]);
    let start = Instant::now();
    sleep(Duration::from_secs(3));
    assert!(fake.looks_since(start) >= 2, "it has stopped asking");
    page.evaluate("void (String.prototype.localeCompare = window.right)");
    page.shows(&["Connected", "laptop"]);
    page.shows_not(&["This window has a problem"]);
}

/// Nothing that comes from elsewhere can run, whatever it looks like.
fn attacker(test: &Test) {
    let Test { page, fake } = test;
    let evil = [
        "<img src=x onerror=window.hacked=1>",
        "<script>window.hacked=2</script>",
        "\"><svg onload=window.hacked=3>",
        "javascript:window.hacked=4",
        "${window.hacked=5}{0}{1}$&",
    ];
    let peers = evil
        .iter()
        .zip(10..)
        .map(|(name, last)| peer(name, last, direct(), json!(1), json!(1)));
    let mut status = status(
        peers.collect(),
        relay_works(),
        json!([
            { "network": evil[0], "interface": evil[1], "overlap": "same" },
        ]),
    );
    status["device"]["name"] = json!(evil[2]);
    let space = |n: usize| json!({ "id": evil[n], "name": evil[n], "server": evil[(n + 1) % 5] });
    fake.say(state(json!({
        "phase": "connected", "why": evil[1], "status": status, "release": evil[0],
        "space": space(0), "spaces": [space(0), space(1), space(2), space(3)],
        "joining": { "space": space(1), "phase": "refused", "for_seconds": 1, "why": evil[2] },
        "device": { "name": evil[3], "fingerprint": evil[2] },
    })));
    page.shows(&evil);
    page.picture("27-attacker");
    for phase in ["connecting", "failed", "asleep"] {
        fake.say(at_home(phase, json!({ "why": evil[0], "space": space(2) })));
        page.shows(&[evil[0], evil[2]]);
    }
    // The question before a removal, and what is in the fields.
    fake.say(state(
        json!({ "spaces": [space(0)], "device": { "name": evil[2], "fingerprint": null } }),
    ));
    page.shows(&["Join a space", evil[0]]);
    page.press("Remove");
    page.shows(&["Remove <img src=x onerror=window.hacked=1>?"]);
    page.press("Cancel");
    let strange =
        "document.querySelectorAll('main :is(img, svg, script, a, iframe), body script').length";
    assert_eq!(page.evaluate(strange), 0);

    // Characters that nobody sees, and that would turn the text around.
    fake.say(at_home(
        "failed",
        json!({ "why": "a\u{202e}b\u{200b}c\u{1b}[2J" }),
    ));
    page.shows(&["a\u{fffd}b\u{fffd}c\u{fffd}[2J"]);

    // And if one of our own lines were wrong, the web view would still refuse: HTML from a
    // name, a script in the page, another page, another window, the network.
    let not_even_html = page.evaluate(
        "(() => {
           window.refused = [];
           document.addEventListener('securitypolicyviolation',
             (event) => window.refused.push(event.effectiveDirective));
           const place = document.body.appendChild(document.createElement('div'));
           let threw = false;
           try { place.innerHTML = '<img src=nowhere onerror=\"window.hacked = 6\">' } catch { threw = true }
           const image = document.createElement('img');
           try { image.setAttribute('onerror', 'window.hacked = 7') } catch {}
           image.src = 'nowhere';
           const script = document.createElement('script');
           try { script.append('window.hacked = 8') } catch {}
           place.append(image, script);
           // Later, because what a debugger runs may do this.
           setTimeout(() => window.eval('window.hacked = 9'));
           fetch('https://example.org/').then(() => { window.hacked = 10 }, () => { window.offline = true });
           return threw })()",
    );
    // The web view of macOS 26.2 makes HTML of it, but runs nothing in it.
    assert_eq!(not_even_html, cfg!(windows));
    sleep(Duration::from_millis(1000));
    assert_eq!(
        page.evaluate("window.offline ?? false"),
        true,
        "the page reached the network"
    );
    let refused = page.evaluate("window.refused.toSorted()");
    println!("    refused: {refused}");
    let refused = refused.to_string();
    let script = ["script-src", "require-trusted-types-for"];
    assert!(refused.contains("connect-src") && script.iter().any(|rule| refused.contains(rule)));
    assert_eq!(
        page.evaluate("window.open('https://example.org/') === null"),
        true
    );
    let address = page.evaluate("location.href");
    for elsewhere in [
        "https://example.org/",
        "file:///C:/Windows/win.ini",
        "data:text/html,x",
    ] {
        page.evaluate(&format!("void (location.href = '{elsewhere}')"));
        sleep(Duration::from_millis(400));
        assert_eq!(
            page.evaluate("location.href"),
            address,
            "went to {elsewhere}"
        );
    }
    assert_eq!(
        page.evaluate("window.hacked ?? null"),
        Value::Null,
        "something ran"
    );
    page.shows(&["MeshNet"]);
    fake::START.lock().unwrap().clone().unwrap();
}
