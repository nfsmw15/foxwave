//! Runs a real server on localhost and drives it with real clients.

use std::path::PathBuf;
use std::time::Duration;

use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::timeout;
use voicechat_client_core::protocol::*;
use voicechat_client_core::{connect, ConnectError, Connected, Event, Identity};
use voicechat_server::{Config, Server};

struct TestServer {
    addr: String,
    fingerprint: String,
    admin_key: String,
    _dir: TempDir,
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

async fn start_server() -> TestServer {
    let dir = std::env::temp_dir().join(format!("voicechat-test-{}", hex_id()));
    let server = Server::bind(Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        data_dir: dir.clone(),
        server_name: "Test".into(),
        welcome_message: "Hallo".into(),
    })
    .unwrap();
    let addr = server.local_addr().unwrap().to_string();
    let fingerprint = server.fingerprint.clone();
    let admin_key = server.admin_key.clone().expect("fresh server has admin key");
    tokio::spawn(server.run());
    TestServer {
        addr,
        fingerprint,
        admin_key,
        _dir: TempDir(dir),
    }
}

fn hex_id() -> String {
    format!("{:016x}", rand_u64())
}

fn rand_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
    h.finish()
}

async fn join(server: &TestServer, nick: &str) -> Connected {
    connect(&server.addr, nick, &Identity::generate(), Some(&server.fingerprint))
        .await
        .unwrap()
}

/// Waits for the next control message matching `pred`, skipping others.
async fn expect_msg(events: &mut UnboundedReceiver<Event>, pred: impl Fn(&ServerMsg) -> bool) -> ServerMsg {
    timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await.expect("event stream ended") {
                Event::Message(m) if pred(&m) => return m,
                Event::Disconnected(r) => panic!("disconnected: {r}"),
                _ => {}
            }
        }
    })
    .await
    .expect("timed out waiting for message")
}

#[tokio::test]
async fn welcome_lists_lobby_and_self() {
    let server = start_server().await;
    let c = join(&server, "anna").await;
    assert_eq!(c.session.fingerprint, server.fingerprint);
    assert_eq!(c.welcome.server_name, "Test");
    assert!(c.welcome.channels.iter().any(|ch| ch.name == "Lobby"));
    let me = c.welcome.clients.iter().find(|x| x.id == c.welcome.your_id).unwrap();
    assert_eq!(me.nickname, "anna");
    assert_eq!(me.channel, c.welcome.default_channel);
}

#[tokio::test]
async fn wrong_fingerprint_is_rejected() {
    let server = start_server().await;
    let err = connect(&server.addr, "eve", &Identity::generate(), Some(&"00".repeat(32)))
        .await
        .err()
        .expect("must fail");
    assert!(matches!(err, ConnectError::FingerprintMismatch { .. }), "{err}");
}

#[tokio::test]
async fn duplicate_nicknames_get_suffix() {
    let server = start_server().await;
    let _a = join(&server, "max").await;
    let b = join(&server, "max").await;
    let me = b.welcome.clients.iter().find(|x| x.id == b.welcome.your_id).unwrap();
    assert_eq!(me.nickname, "max1");
}

#[tokio::test]
async fn channel_text_reaches_only_same_channel() {
    let server = start_server().await;
    let a = join(&server, "a").await;
    let mut b = join(&server, "b").await;
    let mut a_events = a.events;
    expect_msg(&mut a_events, |m| matches!(m, ServerMsg::ClientJoined(_))).await;

    a.session
        .send(ClientMsg::SendText {
            target: TextTarget::Channel,
            text: "hallo lobby".into(),
        })
        .unwrap();
    let got = expect_msg(&mut b.events, |m| matches!(m, ServerMsg::Text { .. })).await;
    let ServerMsg::Text { from_name, text, .. } = got else { unreachable!() };
    assert_eq!((from_name.as_str(), text.as_str()), ("a", "hallo lobby"));
}

#[tokio::test]
async fn normal_user_cannot_create_channel_but_admin_can() {
    let server = start_server().await;
    let mut c = join(&server, "user").await;

    let create = || ClientMsg::CreateChannel {
        parent: None,
        name: "Gaming".into(),
        topic: String::new(),
        password: Some("geheim".into()),
    };
    c.session.send(create()).unwrap();
    let err = expect_msg(&mut c.events, |m| matches!(m, ServerMsg::Error { .. })).await;
    assert!(matches!(err, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. }));

    c.session
        .send(ClientMsg::UsePrivilegeKey {
            key: server.admin_key.clone(),
        })
        .unwrap();
    let upd = expect_msg(&mut c.events, |m| matches!(m, ServerMsg::ClientUpdated(_))).await;
    let ServerMsg::ClientUpdated(info) = upd else { unreachable!() };
    assert_eq!(info.group, 1, "now admin");

    c.session.send(create()).unwrap();
    let created = expect_msg(&mut c.events, |m| matches!(m, ServerMsg::ChannelCreated(_))).await;
    let ServerMsg::ChannelCreated(ch) = created else { unreachable!() };
    assert_eq!(ch.name, "Gaming");
    assert!(ch.has_password);
}

#[tokio::test]
async fn channel_password_is_enforced() {
    let server = start_server().await;
    let mut admin = join(&server, "admin").await;
    admin
        .session
        .send(ClientMsg::UsePrivilegeKey {
            key: server.admin_key.clone(),
        })
        .unwrap();
    admin
        .session
        .send(ClientMsg::CreateChannel {
            parent: None,
            name: "Privat".into(),
            topic: String::new(),
            password: Some("pw".into()),
        })
        .unwrap();
    let ServerMsg::ChannelCreated(ch) =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelCreated(_))).await
    else {
        unreachable!()
    };

    let mut user = join(&server, "user").await;
    let me = user.welcome.your_id;
    user.session
        .send(ClientMsg::JoinChannel {
            channel: ch.id,
            password: Some("falsch".into()),
        })
        .unwrap();
    let err = expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { .. })).await;
    assert!(matches!(err, ServerMsg::Error { code: ErrorCode::WrongPassword, .. }));

    user.session
        .send(ClientMsg::JoinChannel {
            channel: ch.id,
            password: Some("pw".into()),
        })
        .unwrap();
    let moved = expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == me)).await;
    let ServerMsg::ClientUpdated(info) = moved else { unreachable!() };
    assert_eq!(info.channel, ch.id);
}

#[tokio::test]
async fn admin_can_kick_and_normal_user_cannot() {
    let server = start_server().await;
    let mut admin = join(&server, "admin").await;
    let mut victim = join(&server, "victim").await;
    let victim_id = victim.welcome.your_id;
    let admin_id = admin.welcome.your_id;

    victim
        .session
        .send(ClientMsg::KickClient {
            client: admin_id,
            reason: "nope".into(),
        })
        .unwrap();
    let err = expect_msg(&mut victim.events, |m| matches!(m, ServerMsg::Error { .. })).await;
    assert!(matches!(err, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. }));

    admin
        .session
        .send(ClientMsg::UsePrivilegeKey {
            key: server.admin_key.clone(),
        })
        .unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == admin_id)).await;
    admin
        .session
        .send(ClientMsg::KickClient {
            client: victim_id,
            reason: "Tschüss".into(),
        })
        .unwrap();

    let kicked = expect_msg(&mut victim.events, |m| matches!(m, ServerMsg::Kicked { .. })).await;
    assert_eq!(kicked, ServerMsg::Kicked { reason: "Tschüss".into() });
    let left = expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ClientLeft { .. })).await;
    assert_eq!(
        left,
        ServerMsg::ClientLeft {
            id: victim_id,
            reason: LeaveReason::Kicked
        }
    );
}

#[tokio::test]
async fn voice_is_forwarded_within_channel_and_respects_deafen() {
    let server = start_server().await;
    let a = join(&server, "sprecher").await;
    let mut b = join(&server, "hoerer").await;
    let a_id = a.welcome.your_id;

    a.session.send_voice(7, 0, b"opus-frame").unwrap();
    let packet = timeout(Duration::from_secs(5), async {
        loop {
            if let Event::Voice(p) = b.events.recv().await.unwrap() {
                return p;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(packet.from, a_id);
    assert_eq!(packet.seq, 7);
    assert_eq!(&packet.payload[..], b"opus-frame");

    // Deafened listeners receive nothing.
    let b_id = b.welcome.your_id;
    b.session
        .send(ClientMsg::SetVoiceState {
            muted: false,
            deafened: true,
        })
        .unwrap();
    expect_msg(&mut b.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == b_id && c.deafened)).await;
    a.session.send_voice(8, 0, b"second").unwrap();
    let got = timeout(Duration::from_millis(500), async {
        loop {
            if let Event::Voice(p) = b.events.recv().await.unwrap() {
                return p;
            }
        }
    })
    .await;
    assert!(got.is_err(), "deafened client received voice");
}

#[tokio::test]
async fn identity_keeps_group_across_reconnects() {
    let server = start_server().await;
    let id = Identity::generate();
    let mut c = connect(&server.addr, "boss", &id, Some(&server.fingerprint)).await.unwrap();
    c.session
        .send(ClientMsg::UsePrivilegeKey {
            key: server.admin_key.clone(),
        })
        .unwrap();
    expect_msg(&mut c.events, |m| matches!(m, ServerMsg::ClientUpdated(_))).await;
    c.session.close();

    let again = connect(&server.addr, "boss", &id, Some(&server.fingerprint)).await.unwrap();
    let me = again.welcome.clients.iter().find(|x| x.id == again.welcome.your_id).unwrap();
    assert_eq!(me.group, 1);
}

#[tokio::test]
async fn echo_test_returns_voice_only_to_sender() {
    let server = start_server().await;
    let mut a = join(&server, "tester").await;
    let mut b = join(&server, "nachbar").await;
    let a_id = a.welcome.your_id;

    a.session.send(ClientMsg::SetEchoTest { on: true }).unwrap();
    // Ping round trip guarantees the flag is set before voice is sent.
    a.session.send(ClientMsg::Ping { nonce: 1 }).unwrap();
    expect_msg(&mut a.events, |m| matches!(m, ServerMsg::Pong { nonce: 1 })).await;

    a.session.send_voice(1, 0, b"echo").unwrap();
    let packet = timeout(Duration::from_secs(5), async {
        loop {
            if let Event::Voice(p) = a.events.recv().await.unwrap() {
                return p;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!((packet.from, &packet.payload[..]), (a_id, &b"echo"[..]));

    let leaked = timeout(Duration::from_millis(300), async {
        loop {
            if let Event::Voice(p) = b.events.recv().await.unwrap() {
                return p;
            }
        }
    })
    .await;
    assert!(leaked.is_err(), "neighbour heard the echo test");
}
