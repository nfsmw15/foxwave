//! Runs a real server on localhost and drives it with real clients.

use std::path::PathBuf;
use std::time::Duration;

use tokio::sync::mpsc::Receiver;
use tokio::time::timeout;
use foxwave_client_core::protocol::*;
use foxwave_client_core::{connect, fetch_fingerprint, ConnectError, Connected, Event, Identity};
use foxwave_server::{Config, Limits, Server};

/// Low proof-of-work level so tests don't spend time hashing.
const TEST_LEVEL: u8 = 8;

struct TestServer {
    farewell: Option<foxwave_server::Farewell>,
    addr: String,
    fingerprint: String,
    admin_key: String,
    instance_key: String,
    dir: TempDir,
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn test_limits() -> Limits {
    Limits {
        min_security_level: TEST_LEVEL,
        // All test clients come from 127.0.0.1.
        max_connections_per_ip: 32,
        ..Limits::default()
    }
}

async fn start_server() -> TestServer {
    start_server_with(test_limits(), None).await
}

async fn start_server_with(limits: Limits, password: Option<&str>) -> TestServer {
    start_server_keeping_ips(limits, password, None).await
}

async fn start_server_keeping_ips(limits: Limits, password: Option<&str>, keep_ip_days: Option<u32>) -> TestServer {
    let dir = std::env::temp_dir().join(format!("foxwave-test-{}", hex_id()));
    let server = Server::bind(Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        data_dir: dir.clone(),
        server_name: "Test".into(),
        description: "Hallo".into(),
        server_password: password.map(str::to_string),
        limits,
        reset_settings: false,
        keep_ip_days,
        keep_deleted_days: 30,
        channel_files: Default::default(),
    })
    .unwrap();
    let addr = server.local_addr().unwrap().to_string();
    let fingerprint = server.fingerprint.clone();
    let admin_key = server.admin_key.clone().expect("fresh server has admin key");
    let instance_key = server.instance_key.clone().expect("fresh instance has an instance key");
    let farewell = Some(server.farewell());
    tokio::spawn(server.run());
    TestServer {
        farewell,
        addr,
        fingerprint,
        admin_key,
        instance_key,
        dir: TempDir(dir),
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

fn test_identity() -> Identity {
    let id = Identity::from_parts(rand_secret(), 0);
    id.improve(TEST_LEVEL);
    id
}

fn rand_secret() -> [u8; 32] {
    let mut s = [0u8; 32];
    for chunk in s.chunks_mut(8) {
        chunk.copy_from_slice(&rand_u64().to_le_bytes());
    }
    s
}

async fn join(server: &TestServer, nick: &str) -> Connected {
    connect(&server.addr, nick, &test_identity(), Some(&server.fingerprint), None, None)
        .await
        .unwrap()
}

async fn next_disconnect(events: &mut Receiver<Event>) -> String {
    timeout(Duration::from_secs(5), async {
        loop {
            match events.recv().await {
                Some(Event::Disconnected(r)) => return r,
                None => return "stream ended".to_string(),
                _ => {}
            }
        }
    })
    .await
    .expect("expected a disconnect")
}

/// Waits for the next control message matching `pred`, skipping others.
async fn expect_msg(events: &mut Receiver<Event>, pred: impl Fn(&ServerMsg) -> bool) -> ServerMsg {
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
    assert_eq!(c.welcome.server.name, "Test");
    assert_eq!(c.welcome.server.description, "Hallo");
    assert!(!c.welcome.server.has_password);
    assert!(c.welcome.channels.iter().any(|ch| ch.name == "Lobby"));
    let me = c.welcome.clients.iter().find(|x| x.id == c.welcome.your_id).unwrap();
    assert_eq!(me.nickname, "anna");
    assert_eq!(me.channel, c.welcome.default_channel);
}

#[tokio::test]
async fn wrong_fingerprint_is_rejected() {
    let server = start_server().await;
    let err = connect(&server.addr, "eve", &test_identity(), Some(&"00".repeat(32)), None, None)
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
        codec: Codec::DEFAULT,
        icon: Icon::Default,
        needed_talk_power: 0,
        access: ChannelAccess::default(),
        lifetime: ChannelLifetime::Permanent,
        style: Default::default(),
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
            codec: Codec::DEFAULT,
            icon: Icon::Default,
            needed_talk_power: 0,
            access: ChannelAccess::default(),
            lifetime: ChannelLifetime::Permanent,
            style: Default::default(),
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
    let id = test_identity();
    let mut c = connect(&server.addr, "boss", &id, Some(&server.fingerprint), None, None).await.unwrap();
    c.session
        .send(ClientMsg::UsePrivilegeKey {
            key: server.admin_key.clone(),
        })
        .unwrap();
    expect_msg(&mut c.events, |m| matches!(m, ServerMsg::ClientUpdated(_))).await;
    c.session.close();

    let again = connect(&server.addr, "boss", &id, Some(&server.fingerprint), None, None).await.unwrap();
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

// ---- abuse protection ----

#[tokio::test]
async fn stopping_server_says_goodbye() {
    let mut server = start_server().await;
    let mut alice = join(&server, "Alice").await;
    // Well before the idle timeout of 30 seconds.
    server.farewell.take().unwrap().say().await;
    let reason = next_disconnect(&mut alice.events).await;
    assert_eq!(reason, SERVER_STOPPING);
}

#[tokio::test]
async fn server_password_is_required() {
    let server = start_server_with(test_limits(), Some("geheim")).await;
    for wrong in [None, Some("falsch")] {
        let err = connect(&server.addr, "x", &test_identity(), Some(&server.fingerprint), wrong, None)
            .await
            .err()
            .expect("must be rejected");
        assert!(
            matches!(err, ConnectError::Rejected { code: ErrorCode::WrongServerPassword, .. }),
            "{err}"
        );
    }
    connect(&server.addr, "x", &test_identity(), Some(&server.fingerprint), Some("geheim"), None)
        .await
        .unwrap();
}

#[tokio::test]
async fn server_password_guessing_locks_out_ip() {
    let server = start_server_with(test_limits(), Some("geheim")).await;
    for _ in 0..5 {
        let _ = connect(&server.addr, "x", &test_identity(), Some(&server.fingerprint), Some("rate"), None).await;
    }
    // Even the right password is refused while locked out.
    let err = connect(&server.addr, "x", &test_identity(), Some(&server.fingerprint), Some("geheim"), None)
        .await
        .err()
        .expect("locked out");
    assert!(matches!(err, ConnectError::Rejected { code: ErrorCode::RateLimited, .. }), "{err}");
}

#[tokio::test]
async fn weak_identity_is_raised_to_server_level() {
    let limits = Limits {
        min_security_level: 12,
        ..test_limits()
    };
    let server = start_server_with(limits, None).await;
    let id = Identity::from_parts(rand_secret(), 0);
    id.improve(4);
    assert!(id.security_level() < 12);
    connect(&server.addr, "x", &id, Some(&server.fingerprint), None, None).await.unwrap();
    assert!(id.security_level() >= 12);
}

#[tokio::test]
async fn connections_per_ip_are_limited() {
    let limits = Limits {
        max_connections_per_ip: 2,
        ..test_limits()
    };
    let server = start_server_with(limits, None).await;
    let _a = join(&server, "a").await;
    let _b = join(&server, "b").await;
    let third = connect(&server.addr, "c", &test_identity(), Some(&server.fingerprint), None, None).await;
    assert!(third.is_err(), "third connection from the same IP must be refused");
}

#[tokio::test]
async fn server_full_is_reported() {
    let limits = Limits {
        max_clients: 1,
        ..test_limits()
    };
    let server = start_server_with(limits, None).await;
    let _a = join(&server, "a").await;
    let err = connect(&server.addr, "b", &test_identity(), Some(&server.fingerprint), None, None)
        .await
        .err()
        .expect("full");
    assert!(matches!(err, ConnectError::Rejected { code: ErrorCode::ServerFull, .. }), "{err}");
}

#[tokio::test]
async fn chat_spam_is_rate_limited() {
    let server = start_server().await;
    let mut c = join(&server, "spammer").await;
    for i in 0..15 {
        c.session
            .send(ClientMsg::SendText {
                target: TextTarget::Server,
                text: format!("spam {i}"),
            })
            .unwrap();
    }
    expect_msg(&mut c.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::RateLimited, .. })).await;
}

/// Sends as fast as the client's bounded queue allows; stops once the
/// connection is gone.
async fn flood(c: &Connected, msgs: impl Iterator<Item = ClientMsg>) {
    for msg in msgs {
        loop {
            match c.session.send(msg.clone()) {
                Ok(()) => break,
                Err(e) if e.to_string().contains("closed") => return,
                Err(_) => tokio::time::sleep(Duration::from_millis(1)).await,
            }
        }
    }
}

#[tokio::test]
async fn flooding_client_is_disconnected() {
    let server = start_server().await;
    let mut c = join(&server, "flood").await;
    flood(&c, (0..400).map(|nonce| ClientMsg::Ping { nonce })).await;
    let reason = next_disconnect(&mut c.events).await;
    assert!(reason.contains("flooding"), "{reason}");
}

#[tokio::test]
async fn privilege_key_guessing_locks_out() {
    let server = start_server().await;
    let mut c = join(&server, "guesser").await;
    for i in 0..5 {
        c.session
            .send(ClientMsg::UsePrivilegeKey {
                key: format!("wrong{i}"),
            })
            .unwrap();
        expect_msg(&mut c.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::NotFound, .. })).await;
    }
    c.session
        .send(ClientMsg::UsePrivilegeKey {
            key: server.admin_key.clone(),
        })
        .unwrap();
    expect_msg(&mut c.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::RateLimited, .. })).await;
}

#[tokio::test]
async fn channel_count_is_capped() {
    let limits = Limits {
        max_channels: 2,
        ..test_limits()
    };
    let server = start_server_with(limits, None).await;
    let mut admin = join(&server, "admin").await;
    admin
        .session
        .send(ClientMsg::UsePrivilegeKey {
            key: server.admin_key.clone(),
        })
        .unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ClientUpdated(_))).await;
    let create = |name: &str| ClientMsg::CreateChannel {
        parent: None,
        name: name.into(),
        topic: String::new(),
        password: None,
        codec: Codec::DEFAULT,
        icon: Icon::Default,
        needed_talk_power: 0,
        access: ChannelAccess::default(),
        lifetime: ChannelLifetime::Permanent,
        style: Default::default(),
    };
    admin.session.send(create("eins")).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelCreated(_))).await;
    admin.session.send(create("zwei")).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::LimitReached, .. })).await;
}

#[tokio::test]
async fn throwaway_identities_are_not_persisted() {
    let server = start_server().await;
    for i in 0..3 {
        let c = join(&server, &format!("gast{i}")).await;
        c.session.close();
    }
    let db = open_db(&server.dir.0);
    let users: i64 = db.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0)).unwrap();
    assert_eq!(users, 0);
}

#[cfg(unix)]
#[tokio::test]
async fn data_files_are_private() {
    use std::os::unix::fs::PermissionsExt;
    let server = start_server().await;
    for f in ["foxwave.db", "key.der"] {
        let mode = std::fs::metadata(server.dir.0.join(f)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "{f}");
    }
    let mode = std::fs::metadata(&server.dir.0).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
}

// ---- bans ----

async fn join_admin(server: &TestServer, nick: &str, id: &Identity) -> Connected {
    let mut c = connect(&server.addr, nick, id, Some(&server.fingerprint), None, None).await.unwrap();
    c.session
        .send(ClientMsg::UsePrivilegeKey {
            key: server.admin_key.clone(),
        })
        .unwrap();
    let me = c.welcome.your_id;
    expect_msg(&mut c.events, |m| matches!(m, ServerMsg::ClientUpdated(x) if x.id == me && x.group == 1)).await;
    c
}

fn ban(client: ClientId, duration_secs: Option<u64>, ban_ip: bool) -> ClientMsg {
    ClientMsg::BanClient {
        client,
        reason: "Störenfried".into(),
        duration_secs,
        ban_ip,
    }
}

fn assert_banned(result: Result<Connected, ConnectError>) {
    match result {
        Err(ConnectError::Rejected { code: ErrorCode::Banned, message }) => {
            assert!(message.contains("gebannt"), "{message}")
        }
        Err(e) => panic!("expected ban, got {e}"),
        Ok(_) => panic!("expected ban, but connected"),
    }
}

#[tokio::test]
async fn ban_removes_client_and_blocks_its_identity() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let victim_id = test_identity();
    let mut victim = connect(&server.addr, "victim", &victim_id, Some(&server.fingerprint), None, None)
        .await
        .unwrap();
    let vid = victim.welcome.your_id;

    admin.session.send(ban(vid, None, false)).unwrap();
    let kicked = expect_msg(&mut victim.events, |m| matches!(m, ServerMsg::Kicked { .. })).await;
    assert!(matches!(kicked, ServerMsg::Kicked { reason } if reason.contains("dauerhaft gebannt: Störenfried")));
    let left = expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ClientLeft { .. })).await;
    assert_eq!(
        left,
        ServerMsg::ClientLeft {
            id: vid,
            reason: LeaveReason::Banned
        }
    );

    assert_banned(connect(&server.addr, "victim", &victim_id, Some(&server.fingerprint), None, None).await);
    // Without an IP ban, a different identity from the same address may join.
    join(&server, "someone-else").await;
}

#[tokio::test]
async fn ip_ban_blocks_new_identities_but_not_moderators() {
    let server = start_server().await;
    let admin_id = test_identity();
    let admin = join_admin(&server, "admin", &admin_id).await;
    let victim = join(&server, "victim").await;
    admin.session.send(ban(victim.welcome.your_id, None, true)).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;

    // Everyone here shares 127.0.0.1, like a household behind one router.
    assert_banned(connect(&server.addr, "neu", &test_identity(), Some(&server.fingerprint), None, None).await);
    admin.session.close();
    connect(&server.addr, "admin", &admin_id, Some(&server.fingerprint), None, None)
        .await
        .expect("the admin is exempt from IP bans");
}

#[tokio::test]
async fn temporary_ban_expires() {
    let server = start_server().await;
    let admin = join_admin(&server, "admin", &test_identity()).await;
    let victim_id = test_identity();
    let victim = connect(&server.addr, "victim", &victim_id, Some(&server.fingerprint), None, None)
        .await
        .unwrap();
    admin.session.send(ban(victim.welcome.your_id, Some(1), false)).unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_banned(connect(&server.addr, "victim", &victim_id, Some(&server.fingerprint), None, None).await);
    tokio::time::sleep(Duration::from_millis(2100)).await;
    connect(&server.addr, "victim", &victim_id, Some(&server.fingerprint), None, None)
        .await
        .expect("ban has expired");
}

#[tokio::test]
async fn normal_user_cannot_ban() {
    let server = start_server().await;
    let mut a = join(&server, "a").await;
    let b = join(&server, "b").await;
    a.session.send(ban(b.welcome.your_id, None, false)).unwrap();
    expect_msg(&mut a.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
}

#[tokio::test]
async fn bans_can_be_listed_and_lifted() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let victim_id = test_identity();
    let victim = connect(&server.addr, "victim", &victim_id, Some(&server.fingerprint), None, None)
        .await
        .unwrap();
    admin.session.send(ban(victim.welcome.your_id, Some(3600), false)).unwrap();

    admin.session.send(ClientMsg::ListBans).unwrap();
    let ServerMsg::BanList(list) = expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::BanList(_))).await else {
        unreachable!()
    };
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].nickname, "victim");
    assert_eq!(list[0].banned_by, "admin");
    assert!(list[0].expires_at.is_some() && list[0].ip.is_none());

    admin.session.send(ClientMsg::Unban { ban: list[0].id }).unwrap();
    let ServerMsg::BanList(list) = expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::BanList(_))).await else {
        unreachable!()
    };
    assert!(list.is_empty());
    connect(&server.addr, "victim", &victim_id, Some(&server.fingerprint), None, None)
        .await
        .expect("unbanned");
}

#[tokio::test]
async fn moderators_cannot_act_on_each_other() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let mut m1 = join(&server, "mod1").await;
    let m2 = join(&server, "mod2").await;
    for c in [m1.welcome.your_id, m2.welcome.your_id] {
        admin.session.send(ClientMsg::SetClientGroup { client: c, group: 2 }).unwrap();
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ClientUpdated(x) if x.id == c && x.group == 2)).await;
    }
    m1.session
        .send(ClientMsg::KickClient {
            client: m2.welcome.your_id,
            reason: String::new(),
        })
        .unwrap();
    expect_msg(&mut m1.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
    // ...and certainly not on the admin.
    m1.session.send(ban(admin.welcome.your_id, None, false)).unwrap();
    expect_msg(&mut m1.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
}

/// Regression test for an authentication relay found in an audit: a malicious
/// server M forwards a victim's handshake to server B to log in as the victim.
/// The signature is bound to the TLS session, so B must reject it.
#[tokio::test]
async fn relayed_authentication_is_rejected() {
    use std::sync::Arc;
    use rustls::pki_types::PrivatePkcs8KeyDer;

    let b = start_server().await;
    let victim = test_identity();
    // The victim is a known admin on B.
    join_admin(&b, "victim", &victim).await.session.close();

    // Malicious server M with its own certificate.
    let cert = rcgen::generate_simple_self_signed(vec![SERVER_NAME.to_string()]).unwrap();
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.cert.der().clone()],
            PrivatePkcs8KeyDer::from(cert.key_pair.serialize_der()).into(),
        )
        .unwrap();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let config = quinn::ServerConfig::with_crypto(Arc::new(
        quinn::crypto::rustls::QuicServerConfig::try_from(tls).unwrap(),
    ));
    let m = quinn::Endpoint::server(config, "127.0.0.1:0".parse().unwrap()).unwrap();
    let m_addr = m.local_addr().unwrap().to_string();
    let b_addr: std::net::SocketAddr = b.addr.parse().unwrap();
    let b_fingerprint = b.fingerprint.clone();

    let relay = tokio::spawn(async move {
        let conn = m.accept().await.unwrap().await.unwrap();
        let (mut v_send, mut v_recv) = conn.accept_bi().await.unwrap();
        let hello: ClientMsg = read_frame(&mut v_recv).await.unwrap();

        // M connects to B as a client, pinning B's real certificate.
        let mut ep = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
        ep.set_default_client_config(accept_pinned(&b_fingerprint));
        let b_conn = ep.connect(b_addr, SERVER_NAME).unwrap().await.unwrap();
        let (mut b_send, mut b_recv) = b_conn.open_bi().await.unwrap();
        write_frame(&mut b_send, &hello).await.unwrap();
        let challenge: ServerMsg = read_frame(&mut b_recv).await.unwrap();
        write_frame(&mut v_send, &challenge).await.unwrap();
        let auth: ClientMsg = read_frame(&mut v_recv).await.unwrap();
        write_frame(&mut b_send, &auth).await.unwrap();
        read_frame::<_, ServerMsg>(&mut b_recv).await.unwrap()
    });

    // The victim connects to M (trust on first use: no pinned fingerprint).
    let _ = timeout(Duration::from_secs(5), connect(&m_addr, "victim", &victim, None, None, None)).await;
    let answer = timeout(Duration::from_secs(5), relay).await.unwrap().unwrap();
    assert!(
        matches!(answer, ServerMsg::Error { code: ErrorCode::AuthFailed, .. }),
        "B accepted a relayed login: {answer:?}"
    );
}

/// Client config for the relay test that accepts only the given certificate.
fn accept_pinned(fingerprint: &str) -> quinn::ClientConfig {
    use std::sync::Arc;
    use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};

    #[derive(Debug)]
    struct Pinned(String, Arc<rustls::crypto::CryptoProvider>);
    impl ServerCertVerifier for Pinned {
        fn verify_server_cert(
            &self,
            cert: &CertificateDer<'_>,
            _: &[CertificateDer<'_>],
            _: &ServerName<'_>,
            _: &[u8],
            _: UnixTime,
        ) -> Result<ServerCertVerified, rustls::Error> {
            if foxwave_client_core::fingerprint_of(cert) == self.0 {
                Ok(ServerCertVerified::assertion())
            } else {
                Err(rustls::Error::General("wrong cert".into()))
            }
        }
        fn verify_tls12_signature(
            &self,
            m: &[u8],
            c: &CertificateDer<'_>,
            d: &rustls::DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(m, c, d, &self.1.signature_verification_algorithms)
        }
        fn verify_tls13_signature(
            &self,
            m: &[u8],
            c: &CertificateDer<'_>,
            d: &rustls::DigitallySignedStruct,
        ) -> Result<HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(m, c, d, &self.1.signature_verification_algorithms)
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            self.1.signature_verification_algorithms.supported_schemes()
        }
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(Pinned(fingerprint.to_string(), provider)))
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    quinn::ClientConfig::new(Arc::new(quinn::crypto::rustls::QuicClientConfig::try_from(tls).unwrap()))
}

#[tokio::test]
async fn correct_password_spam_is_rate_limited() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    admin
        .session
        .send(ClientMsg::CreateChannel {
            parent: None,
            name: "Privat".into(),
            topic: String::new(),
            password: Some("pw".into()),
            codec: Codec::DEFAULT,
            icon: Icon::Default,
            needed_talk_power: 0,
            access: ChannelAccess::default(),
            lifetime: ChannelLifetime::Permanent,
            style: Default::default(),
        })
        .unwrap();
    let ServerMsg::ChannelCreated(ch) =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelCreated(_))).await
    else {
        unreachable!()
    };
    let mut user = join(&server, "user").await;
    let lobby = user.welcome.default_channel;
    // Bounce between the lobby and the password channel: each entry costs a check.
    for _ in 0..5 {
        for (channel, password) in [(ch.id, Some("pw".to_string())), (lobby, None)] {
            user.session.send(ClientMsg::JoinChannel { channel, password }).unwrap();
        }
    }
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::RateLimited, .. })).await;
}

// ---- server settings ----

fn settings_update(name: &str, password: PasswordChange) -> ClientMsg {
    ClientMsg::SetServerSettings(ServerSettingsUpdate {
        name: name.into(),
        description: "Neue Beschreibung\nZeile 2".into(),
        max_clients: 10,
        max_channels: 50,
        min_security_level: TEST_LEVEL,
        password,
        icon: Icon::Default,
        default_channel: 1,
        chat_history: true,
        channel_files: true,
    })
}

#[tokio::test]
async fn admin_edits_server_settings_live() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let mut user = join(&server, "user").await;

    admin.session.send(ClientMsg::GetServerSettings).unwrap();
    let ServerMsg::ServerSettings(current) =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ServerSettings(_))).await
    else {
        unreachable!()
    };
    assert_eq!(current.name, "Test");

    admin.session.send(settings_update("Umbenannt", PasswordChange::Keep)).unwrap();
    let ServerMsg::ServerUpdated(info) =
        expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ServerUpdated(_))).await
    else {
        unreachable!()
    };
    assert_eq!(info.name, "Umbenannt");
    assert_eq!(info.description, "Neue Beschreibung\nZeile 2");
    assert_eq!(info.max_clients, 10);

    // New clients see the new settings.
    let c = join(&server, "neu").await;
    assert_eq!(c.welcome.server.name, "Umbenannt");
}

#[tokio::test]
async fn only_admins_may_edit_server_settings() {
    let server = start_server().await;
    let mut user = join(&server, "user").await;
    user.session.send(ClientMsg::GetServerSettings).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
    user.session.send(settings_update("gekapert", PasswordChange::Remove)).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
}

#[tokio::test]
async fn server_password_can_be_set_and_removed_from_the_client() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    admin.session.send(settings_update("Privat", PasswordChange::Set("geheim".into()))).unwrap();
    let ServerMsg::ServerUpdated(info) =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ServerUpdated(_))).await
    else {
        unreachable!()
    };
    assert!(info.has_password);

    let err = connect(&server.addr, "x", &test_identity(), Some(&server.fingerprint), None, None)
        .await
        .err()
        .expect("password now required");
    assert!(matches!(err, ConnectError::Rejected { code: ErrorCode::WrongServerPassword, .. }), "{err}");
    connect(&server.addr, "x", &test_identity(), Some(&server.fingerprint), Some("geheim"), None)
        .await
        .expect("right password");

    admin.session.send(settings_update("Offen", PasswordChange::Remove)).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ServerUpdated(i) if !i.has_password)).await;
    connect(&server.addr, "y", &test_identity(), Some(&server.fingerprint), None, None)
        .await
        .expect("public again");
}

#[tokio::test]
async fn invalid_server_settings_are_rejected() {
    let server = start_server().await;
    let admin_id = test_identity();
    join_admin(&server, "admin", &admin_id).await.session.close();
    let bad = [
        ServerSettingsUpdate { max_clients: 0, ..base_update() },
        ServerSettingsUpdate { max_clients: MAX_CONFIGURABLE_CLIENTS + 1, ..base_update() },
        ServerSettingsUpdate { min_security_level: MAX_CONFIGURABLE_SECURITY_LEVEL + 1, ..base_update() },
        ServerSettingsUpdate { name: "  ".into(), ..base_update() },
        ServerSettingsUpdate { name: "Ad\u{202E}min".into(), ..base_update() },
        ServerSettingsUpdate { description: "x".repeat(MAX_DESCRIPTION_LEN + 1), ..base_update() },
        ServerSettingsUpdate { password: PasswordChange::Set(String::new()), ..base_update() },
    ];
    // Settings changes are rate limited (burst of 5), so use a fresh session per chunk.
    for chunk in bad.chunks(4) {
        let mut admin = connect(&server.addr, "admin", &admin_id, Some(&server.fingerprint), None, None)
            .await
            .unwrap();
        for update in chunk {
            admin.session.send(ClientMsg::SetServerSettings(update.clone())).unwrap();
            expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. }))
                .await;
        }
        admin.session.close();
    }
}

fn base_update() -> ServerSettingsUpdate {
    ServerSettingsUpdate {
        name: "Name".into(),
        description: String::new(),
        max_clients: 10,
        max_channels: 10,
        min_security_level: TEST_LEVEL,
        password: PasswordChange::Keep,
        icon: Icon::Default,
        default_channel: 1,
        chat_history: true,
        channel_files: true,
    }
}

#[tokio::test]
async fn lowered_client_limit_applies_to_new_clients() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    admin
        .session
        .send(ClientMsg::SetServerSettings(ServerSettingsUpdate { max_clients: 1, ..base_update() }))
        .unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ServerUpdated(_))).await;
    let err = connect(&server.addr, "b", &test_identity(), Some(&server.fingerprint), None, None)
        .await
        .err()
        .expect("full");
    assert!(matches!(err, ConnectError::Rejected { code: ErrorCode::ServerFull, .. }), "{err}");
}

#[tokio::test]
async fn server_settings_survive_restart() {
    let dir = std::env::temp_dir().join(format!("foxwave-test-{}", hex_id()));
    let _cleanup = TempDir(dir.clone());
    let config = |name: &str| Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        data_dir: dir.clone(),
        server_name: name.into(),
        description: String::new(),
        server_password: None,
        limits: test_limits(),
        reset_settings: false,
        keep_ip_days: None,
        keep_deleted_days: 30,
        channel_files: Default::default(),
    };
    let server = Server::bind(config("Erststart")).unwrap();
    let (addr, fp, key) = (
        server.local_addr().unwrap().to_string(),
        server.fingerprint.clone(),
        server.admin_key.clone().unwrap(),
    );
    let persister = server.persister();
    let task = tokio::spawn(server.run());
    let ts = TestServer {
        farewell: None,
        addr,
        fingerprint: fp,
        admin_key: key,
        instance_key: String::new(),
        dir: TempDir(std::path::PathBuf::from("/nonexistent")),
    };
    let mut admin = join_admin(&ts, "admin", &test_identity()).await;
    admin.session.send(settings_update("Gespeichert", PasswordChange::Keep)).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ServerUpdated(_))).await;
    persister.flush();
    task.abort();
    drop(admin);
    tokio::time::sleep(Duration::from_millis(100)).await;

    // The startup name is ignored now: the admin's choice is stored.
    let again = Server::bind(config("Ignoriert")).unwrap();
    let addr = again.local_addr().unwrap().to_string();
    tokio::spawn(again.run());
    let c = connect(&addr, "x", &test_identity(), Some(&ts.fingerprint), None, None).await.unwrap();
    assert_eq!(c.welcome.server.name, "Gespeichert");
}

#[tokio::test]
async fn channel_codec_can_be_set_and_is_validated() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let music = Codec { kind: CodecKind::Music, quality: 10 };
    admin
        .session
        .send(ClientMsg::CreateChannel {
            parent: None,
            name: "Musik".into(),
            topic: String::new(),
            password: None,
            codec: music,
            icon: Icon::Default,
            needed_talk_power: 0,
            access: ChannelAccess::default(),
            lifetime: ChannelLifetime::Permanent,
            style: Default::default(),
        })
        .unwrap();
    let ServerMsg::ChannelCreated(ch) =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelCreated(_))).await
    else {
        unreachable!()
    };
    assert_eq!(ch.codec, music);

    let voice = Codec { kind: CodecKind::Voice, quality: 3 };
    let edit = |codec| ClientMsg::EditChannel {
        channel: ch.id,
        name: None,
        topic: None,
        password: None,
        codec: Some(codec),
        icon: None,
        needed_talk_power: None,
        access: None,
        lifetime: None,
        style: None,
    };
    admin.session.send(edit(voice)).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.codec == voice)).await;
    admin.session.send(edit(Codec { kind: CodecKind::Voice, quality: 11 })).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;

    // Normal users may not change it.
    let mut user = join(&server, "user").await;
    user.session.send(edit(music)).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
}

// ---- icons ----

/// Smallest byte string the server accepts as a 64x64 PNG icon.
fn test_png(seed: u8) -> Vec<u8> {
    let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    png.extend_from_slice(&64u32.to_be_bytes());
    png.extend_from_slice(&64u32.to_be_bytes());
    png.extend_from_slice(&[8, 6, 0, 0, 0, seed, 0, 0, 0]);
    png
}

async fn upload(c: &mut Connected, data: Vec<u8>) -> String {
    c.session.send(ClientMsg::UploadIcon { data }).unwrap();
    let ServerMsg::IconUploaded { id } =
        expect_msg(&mut c.events, |m| matches!(m, ServerMsg::IconUploaded { .. })).await
    else {
        unreachable!()
    };
    id
}

fn edit_icon(channel: ChannelId, icon: Icon) -> ClientMsg {
    ClientMsg::EditChannel {
        channel,
        name: None,
        topic: None,
        password: None,
        codec: None,
        icon: Some(icon),
        needed_talk_power: None,
        access: None,
        lifetime: None,
        style: None,
    }
}

#[tokio::test]
async fn builtin_icons_are_validated() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let lobby = admin.welcome.default_channel;
    admin.session.send(edit_icon(lobby, Icon::Builtin("game".into()))).unwrap();
    expect_msg(&mut admin.events, |m| {
        matches!(m, ServerMsg::ChannelUpdated(c) if c.icon == Icon::Builtin("game".into()))
    })
    .await;
    admin.session.send(edit_icon(lobby, Icon::Builtin("gibtsnicht".into()))).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;
    admin.session.send(edit_icon(lobby, Icon::Custom("ab".repeat(32)))).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;
}

#[tokio::test]
async fn uploaded_icon_can_be_used_and_fetched_by_others() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let mut user = join(&server, "user").await;
    let png = test_png(1);
    let id = upload(&mut admin, png.clone()).await;
    assert!(is_icon_id(&id));

    admin.session.send(edit_icon(admin.welcome.default_channel, Icon::Custom(id.clone()))).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.icon == Icon::Custom(id.clone())))
        .await;
    user.session.send(ClientMsg::GetIcon { id: id.clone() }).unwrap();
    let ServerMsg::IconData { data, .. } =
        expect_msg(&mut user.events, |m| matches!(m, ServerMsg::IconData { .. })).await
    else {
        unreachable!()
    };
    assert_eq!(data, png);
    // Uploading the same image again yields the same id.
    assert_eq!(upload(&mut admin, png).await, id);
}

#[tokio::test]
async fn icon_uploads_are_restricted_and_validated() {
    let server = start_server().await;
    let mut user = join(&server, "user").await;
    user.session.send(ClientMsg::UploadIcon { data: test_png(1) }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;

    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    for bad in [b"<svg onload=alert(1)></svg>".to_vec(), vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 0]] {
        admin.session.send(ClientMsg::UploadIcon { data: bad }).unwrap();
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;
    }
    // Path tricks in icon ids are not even looked up.
    user.session.send(ClientMsg::GetIcon { id: "../server.json".into() }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::NotFound, .. })).await;
}

#[tokio::test]
async fn uploaded_icons_survive_restart() {
    let dir = std::env::temp_dir().join(format!("foxwave-test-{}", hex_id()));
    let _cleanup = TempDir(dir.clone());
    let config = || Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        data_dir: dir.clone(),
        server_name: "x".into(),
        description: String::new(),
        server_password: None,
        limits: test_limits(),
        reset_settings: false,
        keep_ip_days: None,
        keep_deleted_days: 30,
        channel_files: Default::default(),
    };
    let server = Server::bind(config()).unwrap();
    let ts = TestServer {
        farewell: None,
        addr: server.local_addr().unwrap().to_string(),
        fingerprint: server.fingerprint.clone(),
        admin_key: server.admin_key.clone().unwrap(),
        instance_key: String::new(),
        dir: TempDir(std::path::PathBuf::from("/nonexistent")),
    };
    let persister = server.persister();
    let task = tokio::spawn(server.run());
    let mut admin = join_admin(&ts, "admin", &test_identity()).await;
    let id = upload(&mut admin, test_png(7)).await;
    persister.flush();
    task.abort();
    drop(admin);
    tokio::time::sleep(Duration::from_millis(100)).await;

    let again = Server::bind(config()).unwrap();
    let addr = again.local_addr().unwrap().to_string();
    tokio::spawn(again.run());
    let mut c = connect(&addr, "x", &test_identity(), Some(&ts.fingerprint), None, None).await.unwrap();
    c.session.send(ClientMsg::GetIcon { id: id.clone() }).unwrap();
    expect_msg(&mut c.events, |m| matches!(m, ServerMsg::IconData { id: got, .. } if *got == id)).await;
}

#[tokio::test]
async fn admins_can_join_a_full_server() {
    let server = start_server().await;
    let admin_id = test_identity();
    let mut admin = join_admin(&server, "admin", &admin_id).await;
    admin
        .session
        .send(ClientMsg::SetServerSettings(ServerSettingsUpdate { max_clients: 1, ..base_update() }))
        .unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ServerUpdated(_))).await;
    // Someone else takes the only slot...
    admin.session.close();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let _squatter = join(&server, "squatter").await;
    // ...but the admin still gets in to fix it.
    connect(&server.addr, "admin", &admin_id, Some(&server.fingerprint), None, None)
        .await
        .expect("admins bypass the client limit");
}

// ---- groups and privilege keys ----

async fn new_group(admin: &mut Connected, name: &str, permissions: Permissions) -> GroupInfo {
    admin
        .session
        .send(ClientMsg::CreateGroup {
            name: name.into(),
            permissions,
            talk_power: 0, icon: Icon::Default,
        })
        .unwrap();
    let ServerMsg::GroupCreated(g) = expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::GroupCreated(_))).await
    else {
        unreachable!()
    };
    g
}

#[tokio::test]
async fn admin_manages_groups() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let mut user = join(&server, "user").await;
    let uid = user.welcome.your_id;

    let g = new_group(&mut admin, "Streamer", Permissions::TALK.union(Permissions::SEND_TEXT)).await;
    admin.session.send(ClientMsg::SetClientGroup { client: uid, group: g.id }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == uid && c.group == g.id)).await;

    let more = Permissions::TALK.union(Permissions::SEND_TEXT).union(Permissions::CREATE_CHANNEL);
    admin
        .session
        .send(ClientMsg::EditGroup {
            group: g.id,
            name: Some("VIP".into()),
            permissions: Some(more),
            talk_power: None, icon: None,
        })
        .unwrap();
    let ServerMsg::GroupUpdated(updated) =
        expect_msg(&mut user.events, |m| matches!(m, ServerMsg::GroupUpdated(_))).await
    else {
        unreachable!()
    };
    assert_eq!((updated.name.as_str(), updated.permissions), ("VIP", more));

    // Deleting moves members back to the default group.
    admin.session.send(ClientMsg::DeleteGroup { group: g.id }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::GroupDeleted { id } if *id == g.id)).await;
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == uid && c.group == 3)).await;
}

#[tokio::test]
async fn group_management_cannot_escalate() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    // A "manager" group that may manage groups but not ban or edit the server.
    let manager_perms = Permissions::TALK
        .union(Permissions::SEND_TEXT)
        .union(Permissions::CREATE_TEMPORARY_CHANNEL)
        .union(Permissions::BROWSE_FILES)
        .union(Permissions::MANAGE_GROUPS)
        .union(Permissions::ASSIGN_GROUPS);
    let managers = new_group(&mut admin, "Manager", manager_perms).await;
    let manager_id = test_identity();
    let mut m = connect(&server.addr, "manager", &manager_id, Some(&server.fingerprint), None, None)
        .await
        .unwrap();
    let mid = m.welcome.your_id;
    admin.session.send(ClientMsg::SetClientGroup { client: mid, group: managers.id }).unwrap();
    expect_msg(&mut m.events, |x| matches!(x, ServerMsg::ClientUpdated(c) if c.id == mid && c.group == managers.id)).await;

    let denied = |m: &ServerMsg| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. });
    // Create a group with rights the manager doesn't have.
    m.session
        .send(ClientMsg::CreateGroup { name: "Bann".into(), permissions: Permissions::BAN_CLIENTS, talk_power: 0, icon: Icon::Default })
        .unwrap();
    expect_msg(&mut m.events, denied).await;
    // Edit their own group, the admin group, or lift a group to their own level.
    for group in [managers.id, 1] {
        m.session
            .send(ClientMsg::EditGroup { group, name: Some("x".into()), permissions: None, talk_power: None, icon: None })
            .unwrap();
        expect_msg(&mut m.events, denied).await;
    }
    m.session
        .send(ClientMsg::EditGroup { group: 3, name: None, permissions: Some(manager_perms), talk_power: None, icon: None })
        .unwrap();
    expect_msg(&mut m.events, denied).await;
    // Group changes are rate limited (burst 5); continue in a fresh session.
    m.session.close();
    let mut m = connect(&server.addr, "manager", &manager_id, Some(&server.fingerprint), None, None)
        .await
        .unwrap();
    // Hand out keys for the admin group.
    m.session
        .send(ClientMsg::CreatePrivilegeKey { group: 1, description: String::new() })
        .unwrap();
    expect_msg(&mut m.events, denied).await;
    // But lower groups are fine.
    m.session
        .send(ClientMsg::EditGroup { group: 3, name: Some("Mitglied".into()), permissions: None, talk_power: None, icon: None })
        .unwrap();
    expect_msg(&mut m.events, |x| matches!(x, ServerMsg::GroupUpdated(g) if g.name == "Mitglied")).await;
}

#[tokio::test]
async fn privilege_keys_can_be_created_used_and_revoked() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    admin
        .session
        .send(ClientMsg::CreatePrivilegeKey { group: 2, description: "für Max".into() })
        .unwrap();
    let ServerMsg::PrivilegeKeyCreated { key } =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::PrivilegeKeyCreated { .. })).await
    else {
        unreachable!()
    };
    let ServerMsg::PrivilegeKeys(keys) =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::PrivilegeKeys(_))).await
    else {
        unreachable!()
    };
    let entry = keys.iter().find(|k| k.key == key).expect("listed");
    assert_eq!((entry.group, entry.description.as_str(), entry.created_by.as_str()), (2, "für Max", "admin"));

    let mut max = join(&server, "max").await;
    let id = max.welcome.your_id;
    max.session.send(ClientMsg::UsePrivilegeKey { key: key.clone() }).unwrap();
    expect_msg(&mut max.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == id && c.group == 2)).await;

    // Used keys are gone; a revoked key can't be used either.
    admin
        .session
        .send(ClientMsg::CreatePrivilegeKey { group: 2, description: String::new() })
        .unwrap();
    let ServerMsg::PrivilegeKeyCreated { key: second } =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::PrivilegeKeyCreated { .. })).await
    else {
        unreachable!()
    };
    admin.session.send(ClientMsg::DeletePrivilegeKey { key: second.clone() }).unwrap();
    expect_msg(&mut admin.events, |m| {
        matches!(m, ServerMsg::PrivilegeKeys(k) if !k.iter().any(|x| x.key == second))
    })
    .await;
    let mut late = join(&server, "late").await;
    late.session.send(ClientMsg::UsePrivilegeKey { key: second }).unwrap();
    expect_msg(&mut late.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::NotFound, .. })).await;
}

#[tokio::test]
async fn managers_cannot_mint_peers_but_full_admins_can_make_co_admins() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let manager_perms = Permissions::TALK
        .union(Permissions::SEND_TEXT)
        .union(Permissions::MANAGE_GROUPS)
        .union(Permissions::ASSIGN_GROUPS);
    let managers = new_group(&mut admin, "Manager", manager_perms).await;
    let mut m = join(&server, "manager").await;
    let mid = m.welcome.your_id;
    admin.session.send(ClientMsg::SetClientGroup { client: mid, group: managers.id }).unwrap();
    expect_msg(&mut m.events, |x| matches!(x, ServerMsg::ClientUpdated(c) if c.id == mid && c.group == managers.id)).await;

    let denied = |x: &ServerMsg| matches!(x, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. });
    // A group equal to the manager's own rights...
    m.session
        .send(ClientMsg::CreateGroup { name: "Klon".into(), permissions: manager_perms, talk_power: 0, icon: Icon::Default })
        .unwrap();
    expect_msg(&mut m.events, denied).await;
    // ...keys for the manager's own group...
    m.session
        .send(ClientMsg::CreatePrivilegeKey { group: managers.id, description: String::new() })
        .unwrap();
    expect_msg(&mut m.events, denied).await;
    // ...and assigning it to someone else are all refused.
    let other = join(&server, "other").await;
    m.session
        .send(ClientMsg::SetClientGroup { client: other.welcome.your_id, group: managers.id })
        .unwrap();
    expect_msg(&mut m.events, denied).await;

    // A full admin may still create co-admins.
    admin
        .session
        .send(ClientMsg::CreatePrivilegeKey { group: 1, description: "Co-Admin".into() })
        .unwrap();
    expect_msg(&mut admin.events, |x| matches!(x, ServerMsg::PrivilegeKeyCreated { .. })).await;
    // The manager doesn't even see that key.
    m.session.send(ClientMsg::ListPrivilegeKeys).unwrap();
    let ServerMsg::PrivilegeKeys(keys) = expect_msg(&mut m.events, |x| matches!(x, ServerMsg::PrivilegeKeys(_))).await
    else {
        unreachable!()
    };
    assert!(keys.iter().all(|k| k.group != 1), "{keys:?}");
}

#[tokio::test]
async fn old_exact_ipv6_bans_are_migrated_to_the_network() {
    let dir = std::env::temp_dir().join(format!("foxwave-test-{}", hex_id()));
    let _cleanup = TempDir(dir.clone());
    let config = || Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        data_dir: dir.clone(),
        server_name: "x".into(),
        description: String::new(),
        server_password: None,
        limits: test_limits(),
        reset_settings: false,
        keep_ip_days: None,
        keep_deleted_days: 30,
        channel_files: Default::default(),
    };
    let server = Server::bind(config()).unwrap();
    server.persister().flush();
    drop(server);
    // Simulate a ban written by an older version: exact IPv6 address.
    open_db(&dir)
        .execute(
            "INSERT INTO bans (vserver, id, uid, ip, nickname, reason, banned_by, created_at, expires_at)
             VALUES (1, 1, NULL, '2001:db8:1:2::5', 'alt', '', 'admin', 0, NULL)",
            [],
        )
        .unwrap();

    let server = Server::bind(config()).unwrap();
    server.persister().flush();
    drop(server);
    let ip: String = open_db(&dir).query_row("SELECT ip FROM bans WHERE id = 1", [], |r| r.get(0)).unwrap();
    assert_eq!(ip, "2001:db8:1:2::/64");
}

// ---- away, poke, default channel ----

#[tokio::test]
async fn away_status_is_broadcast() {
    let server = start_server().await;
    let mut a = join(&server, "a").await;
    let mut b = join(&server, "b").await;
    let aid = a.welcome.your_id;
    a.session.send(ClientMsg::SetAway { message: Some("Bin essen\u{202E}".into()) }).unwrap();
    expect_msg(&mut b.events, |m| {
        matches!(m, ServerMsg::ClientUpdated(c) if c.id == aid && c.away.as_deref() == Some("Bin essen"))
    })
    .await;
    a.session.send(ClientMsg::SetAway { message: None }).unwrap();
    expect_msg(&mut a.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == aid && c.away.is_none())).await;
}

#[tokio::test]
async fn poke_reaches_only_the_target() {
    let server = start_server().await;
    let a = join(&server, "anna").await;
    let mut b = join(&server, "bert").await;
    let mut c = join(&server, "carl").await;
    a.session
        .send(ClientMsg::Poke { client: b.welcome.your_id, message: "Hallo?".into() })
        .unwrap();
    let poke = expect_msg(&mut b.events, |m| matches!(m, ServerMsg::Poked { .. })).await;
    assert!(matches!(poke, ServerMsg::Poked { from_name, message, .. } if from_name == "anna" && message == "Hallo?"));
    let leaked = timeout(Duration::from_millis(300), async {
        loop {
            if let Event::Message(ServerMsg::Poked { .. }) = c.events.recv().await.unwrap() {
                return;
            }
        }
    })
    .await;
    assert!(leaked.is_err());
}

#[tokio::test]
async fn admin_sets_default_channel_for_new_clients() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    admin
        .session
        .send(ClientMsg::CreateChannel {
            parent: None,
            name: "Eingang".into(),
            topic: String::new(),
            password: None,
            codec: Codec::DEFAULT,
            icon: Icon::Default,
            needed_talk_power: 0,
            access: ChannelAccess::default(),
            lifetime: ChannelLifetime::Permanent,
            style: Default::default(),
        })
        .unwrap();
    let ServerMsg::ChannelCreated(ch) =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelCreated(_))).await
    else {
        unreachable!()
    };
    admin
        .session
        .send(ClientMsg::SetServerSettings(ServerSettingsUpdate { default_channel: ch.id, ..base_update() }))
        .unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::DefaultChannelChanged { channel } if *channel == ch.id)).await;
    let newbie = join(&server, "neu").await;
    let me = newbie.welcome.clients.iter().find(|c| c.id == newbie.welcome.your_id).unwrap();
    assert_eq!(me.channel, ch.id);
    assert_eq!(newbie.welcome.default_channel, ch.id);
    // The default channel can't be deleted, and unknown channels are refused.
    admin.session.send(ClientMsg::DeleteChannel { channel: ch.id }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { .. })).await;
}

#[tokio::test]
async fn spacers_are_ordinary_channels() {
    // Like in TeamSpeak: shown as separators, but joinable like any channel.
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    admin
        .session
        .send(ClientMsg::CreateChannel {
            parent: None,
            name: "[*spacer1]─".into(),
            topic: String::new(),
            password: None,
            codec: Codec::DEFAULT,
            icon: Icon::Default,
            needed_talk_power: 0,
            access: ChannelAccess::default(),
            lifetime: ChannelLifetime::Permanent,
            style: Default::default(),
        })
        .unwrap();
    let ServerMsg::ChannelCreated(spacer) =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelCreated(_))).await
    else {
        unreachable!()
    };
    let me = admin.welcome.your_id;
    admin.session.send(ClientMsg::JoinChannel { channel: spacer.id, password: None }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == me && c.channel == spacer.id)).await;
}

// ---- virtual servers ----

async fn join_instance_admin(server: &TestServer) -> (Connected, Identity) {
    let id = test_identity();
    let mut c = connect(&server.addr, "boss", &id, Some(&server.fingerprint), None, None).await.unwrap();
    c.session.send(ClientMsg::UseInstanceKey { key: server.instance_key.clone() }).unwrap();
    expect_msg(&mut c.events, |m| matches!(m, ServerMsg::InstanceAdmin(true))).await;
    (c, id)
}

async fn create_vserver(admin: &mut Connected, slug: &str, quota: VServerQuota) -> (u32, String) {
    admin
        .session
        .send(ClientMsg::CreateVServer { slug: slug.into(), name: format!("Server {slug}"), quota })
        .unwrap();
    let ServerMsg::VServerAdminKey { id, key } =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::VServerAdminKey { .. })).await
    else {
        unreachable!()
    };
    (id, key)
}

fn at(server: &TestServer, slug: &str) -> String {
    format!("{}/{slug}", server.addr)
}

#[tokio::test]
async fn instance_key_grants_instance_admin_once() {
    let server = start_server().await;
    let (_boss, _) = join_instance_admin(&server).await;
    let mut other = join(&server, "other").await;
    other.session.send(ClientMsg::UseInstanceKey { key: server.instance_key.clone() }).unwrap();
    expect_msg(&mut other.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::NotFound, .. })).await;
    other.session.send(ClientMsg::ListVServers).unwrap();
    expect_msg(&mut other.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
}

#[tokio::test]
async fn virtual_servers_are_isolated() {
    let server = start_server().await;
    let (mut boss, _) = join_instance_admin(&server).await;
    let (_, key) = create_vserver(&mut boss, "gaming", VServerQuota::default()).await;

    // Unknown names are refused cleanly.
    let err = connect(&at(&server, "gibtsnicht"), "x", &test_identity(), Some(&server.fingerprint), None, None)
        .await
        .err()
        .expect("unknown vserver");
    assert!(matches!(err, ConnectError::Rejected { code: ErrorCode::NotFound, .. }), "{err}");

    let mut g_admin = connect(&at(&server, "gaming"), "gadmin", &test_identity(), Some(&server.fingerprint), None, None)
        .await
        .unwrap();
    assert_eq!(g_admin.welcome.server.name, "Server gaming");
    assert_eq!(g_admin.welcome.clients.len(), 1, "default server's users are not visible here");
    g_admin.session.send(ClientMsg::UsePrivilegeKey { key }).unwrap();
    let me = g_admin.welcome.your_id;
    expect_msg(&mut g_admin.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == me && c.group == 1)).await;

    // A text on the default server doesn't reach the gaming server.
    let mut d_user = join(&server, "default-user").await;
    d_user.session.send(ClientMsg::SendText { target: TextTarget::Server, text: "nur hier".into() }).unwrap();
    expect_msg(&mut d_user.events, |m| matches!(m, ServerMsg::Text { .. })).await;
    let leaked = timeout(Duration::from_millis(300), async {
        loop {
            if let Event::Message(ServerMsg::Text { .. }) = g_admin.events.recv().await.unwrap() {
                return;
            }
        }
    })
    .await;
    assert!(leaked.is_err(), "text crossed virtual servers");
    // The gaming admin has no rights on the default server.
    let mut on_default = join(&server, "gadmin-elsewhere").await;
    on_default.session.send(ClientMsg::GetServerSettings).unwrap();
    expect_msg(&mut on_default.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
}

#[tokio::test]
async fn quotas_limit_virtual_server_admins() {
    let server = start_server().await;
    let (mut boss, _) = join_instance_admin(&server).await;
    let quota = VServerQuota {
        max_clients: 5,
        max_channels: 3,
        max_codec_quality: 4,
        custom_icons: false,
        server_password: false,
        rename: false,
        ..VServerQuota::default()
    };
    let (_, key) = create_vserver(&mut boss, "klein", quota).await;
    let mut a = connect(&at(&server, "klein"), "a", &test_identity(), Some(&server.fingerprint), None, None)
        .await
        .unwrap();
    a.session.send(ClientMsg::UsePrivilegeKey { key }).unwrap();
    expect_msg(&mut a.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.group == 1)).await;

    let denied = |m: &ServerMsg| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. });
    let update = |f: &dyn Fn(&mut ServerSettingsUpdate)| {
        let mut u = ServerSettingsUpdate { name: "Server klein".into(), max_clients: 5, max_channels: 3, ..base_update() };
        f(&mut u);
        ClientMsg::SetServerSettings(u)
    };
    a.session.send(update(&|u| u.max_clients = 6)).unwrap();
    expect_msg(&mut a.events, denied).await;
    a.session.send(update(&|u| u.name = "Umbenannt".into())).unwrap();
    expect_msg(&mut a.events, denied).await;
    a.session.send(update(&|u| u.password = PasswordChange::Set("x".into()))).unwrap();
    expect_msg(&mut a.events, denied).await;
    a.session.send(ClientMsg::UploadIcon { data: test_png(3) }).unwrap();
    expect_msg(&mut a.events, denied).await;

    // Rate limit for settings is 5 per burst; continue on a new connection.
    a.session.close();
}

#[tokio::test]
async fn codec_quality_is_capped_by_quota() {
    let server = start_server().await;
    let (mut boss, _) = join_instance_admin(&server).await;
    let quota = VServerQuota { max_codec_quality: 4, ..VServerQuota::default() };
    let (_, key) = create_vserver(&mut boss, "leise", quota).await;
    let mut a = connect(&at(&server, "leise"), "a", &test_identity(), Some(&server.fingerprint), None, None)
        .await
        .unwrap();
    a.session.send(ClientMsg::UsePrivilegeKey { key }).unwrap();
    expect_msg(&mut a.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.group == 1)).await;
    let create = |q| ClientMsg::CreateChannel {
        parent: None,
        name: format!("q{q}"),
        topic: String::new(),
        password: None,
        codec: Codec { kind: CodecKind::Voice, quality: q },
        icon: Icon::Default,
        needed_talk_power: 0,
        access: ChannelAccess::default(),
        lifetime: ChannelLifetime::Permanent,
        style: Default::default(),
    };
    a.session.send(create(5)).unwrap();
    expect_msg(&mut a.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
    a.session.send(create(4)).unwrap();
    expect_msg(&mut a.events, |m| matches!(m, ServerMsg::ChannelCreated(_))).await;
}

#[tokio::test]
async fn instance_admin_outranks_vserver_admins_and_can_disable_and_delete() {
    let server = start_server().await;
    let (mut boss, boss_id) = join_instance_admin(&server).await;
    let (vid, key) = create_vserver(&mut boss, "clan", VServerQuota::default()).await;
    let mut vadmin = connect(&at(&server, "clan"), "vadmin", &test_identity(), Some(&server.fingerprint), None, None)
        .await
        .unwrap();
    vadmin.session.send(ClientMsg::UsePrivilegeKey { key }).unwrap();
    expect_msg(&mut vadmin.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.group == 1)).await;

    // The instance admin joins the clan server with full rights...
    let boss_there = connect(&at(&server, "clan"), "boss", &boss_id, Some(&server.fingerprint), None, None)
        .await
        .unwrap();
    assert!(boss_there.welcome.instance_admin);
    // ...the vserver admin can't kick them...
    vadmin
        .session
        .send(ClientMsg::KickClient { client: boss_there.welcome.your_id, reason: String::new() })
        .unwrap();
    expect_msg(&mut vadmin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
    // ...but they can kick the vserver admin.
    boss_there
        .session
        .send(ClientMsg::KickClient { client: vadmin.welcome.your_id, reason: "Test".into() })
        .unwrap();
    expect_msg(&mut vadmin.events, |m| matches!(m, ServerMsg::Kicked { .. })).await;
    boss_there.session.close();

    // Disabling disconnects users and refuses new ones; the default can't be disabled.
    let mut user = connect(&at(&server, "clan"), "u", &test_identity(), Some(&server.fingerprint), None, None)
        .await
        .unwrap();
    boss.session.send(ClientMsg::UpdateVServer { id: vid, name: None, enabled: Some(false), quota: None }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Kicked { .. })).await;
    assert!(connect(&at(&server, "clan"), "u2", &test_identity(), Some(&server.fingerprint), None, None).await.is_err());
    boss.session.send(ClientMsg::UpdateVServer { id: 1, name: None, enabled: Some(false), quota: None }).unwrap();
    expect_msg(&mut boss.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;

    boss.session.send(ClientMsg::DeleteVServer { id: vid }).unwrap();
    let ServerMsg::VServerList { vservers, .. } =
        expect_msg(&mut boss.events, |m| matches!(m, ServerMsg::VServerList { vservers, .. } if vservers.len() == 1)).await
    else {
        unreachable!()
    };
    assert!(vservers[0].slug.is_empty());
    // The data is moved aside in the background.
    let mut parked = false;
    for _ in 0..20 {
        parked = std::fs::read_dir(server.dir.0.join("vservers"))
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().starts_with(&format!("deleted-{vid}-")));
        if parked {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(parked, "deleted server data is kept aside");
}

#[tokio::test]
async fn slugs_must_be_valid_and_unique() {
    let server = start_server().await;
    let (mut boss, _) = join_instance_admin(&server).await;
    create_vserver(&mut boss, "eins", VServerQuota::default()).await;
    for (slug, code) in [("eins", ErrorCode::NameInUse), ("EINS", ErrorCode::NameInUse), ("grüße", ErrorCode::InvalidRequest), ("a/b", ErrorCode::InvalidRequest)] {
        boss.session
            .send(ClientMsg::CreateVServer { slug: slug.into(), name: "x".into(), quota: VServerQuota::default() })
            .unwrap();
        expect_msg(&mut boss.events, |m| matches!(m, ServerMsg::Error { code: c, .. } if *c == code)).await;
    }
}

#[tokio::test]
async fn existing_single_server_data_is_migrated() {
    let dir = std::env::temp_dir().join(format!("foxwave-test-{}", hex_id()));
    let _cleanup = TempDir(dir.clone());
    std::fs::create_dir_all(&dir).unwrap();
    // Layout of versions before virtual servers: server.json at the top.
    std::fs::write(dir.join("server.json"), OLD_SERVER_JSON).unwrap();

    let server = Server::bind(Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        data_dir: dir.clone(),
        server_name: "Ignoriert".into(),
        description: String::new(),
        server_password: None,
        limits: test_limits(),
        reset_settings: false,
        keep_ip_days: None,
        keep_deleted_days: 30,
        channel_files: Default::default(),
    })
    .unwrap();
    // Moved into virtual server 1, imported into the database, kept as backup.
    assert!(!dir.join("server.json").exists());
    assert!(dir.join("vservers/1/server.json.migrated").exists());
    assert!(dir.join("foxwave.db").exists());
    let addr = server.local_addr().unwrap().to_string();
    let fp = server.fingerprint.clone();
    tokio::spawn(server.run());
    let c = connect(&addr, "x", &test_identity(), Some(&fp), None, None).await.unwrap();
    assert_eq!(c.welcome.server.name, "Mein alter Server");
}

#[tokio::test]
async fn vserver_admins_cannot_exceed_the_client_quota() {
    let server = start_server().await;
    let (mut boss, _) = join_instance_admin(&server).await;
    let quota = VServerQuota { max_clients: 2, ..VServerQuota::default() };
    let (_, key) = create_vserver(&mut boss, "eng", quota).await;
    // Two admins (the most the quota allows) fill the server...
    let mut admins = Vec::new();
    for i in 0..2 {
        let id = test_identity();
        let mut c = connect(&at(&server, "eng"), &format!("a{i}"), &id, Some(&server.fingerprint), None, None)
            .await
            .unwrap();
        if i == 0 {
            c.session.send(ClientMsg::UsePrivilegeKey { key: key.clone() }).unwrap();
            expect_msg(&mut c.events, |m| matches!(m, ServerMsg::ClientUpdated(x) if x.group == 1)).await;
        }
        admins.push((c, id));
    }
    let second = admins[1].0.welcome.your_id;
    admins[0].0.session.send(ClientMsg::SetClientGroup { client: second, group: 1 }).unwrap();
    expect_msg(&mut admins[0].0.events, |m| matches!(m, ServerMsg::ClientUpdated(x) if x.id == second && x.group == 1)).await;
    // ...and a third admin identity still doesn't get past the quota.
    admins[0].0.session.send(ClientMsg::CreatePrivilegeKey { group: 1, description: String::new() }).unwrap();
    let ServerMsg::PrivilegeKeyCreated { key: third_key } =
        expect_msg(&mut admins[0].0.events, |m| matches!(m, ServerMsg::PrivilegeKeyCreated { .. })).await
    else {
        unreachable!()
    };
    let _ = third_key;
    let err = connect(&at(&server, "eng"), "a2", &test_identity(), Some(&server.fingerprint), None, None)
        .await
        .err()
        .expect("quota reached");
    assert!(matches!(err, ConnectError::Rejected { code: ErrorCode::ServerFull, .. }), "{err}");
    // An admin reconnecting while the server is full is refused too.
    let (c1, id1) = admins.remove(1);
    c1.session.close();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let _filler = connect(&at(&server, "eng"), "filler", &test_identity(), Some(&server.fingerprint), None, None)
        .await
        .unwrap();
    let err = connect(&at(&server, "eng"), "a1", &id1, Some(&server.fingerprint), None, None)
        .await
        .err()
        .expect("admins can't exceed the quota");
    assert!(matches!(err, ConnectError::Rejected { code: ErrorCode::ServerFull, .. }), "{err}");
}

#[tokio::test]
async fn lowering_the_codec_quota_clamps_existing_channels() {
    let server = start_server().await;
    let (mut boss, _) = join_instance_admin(&server).await;
    let (vid, _) = create_vserver(&mut boss, "hifi", VServerQuota::default()).await;
    let mut user = connect(&at(&server, "hifi"), "u", &test_identity(), Some(&server.fingerprint), None, None)
        .await
        .unwrap();
    let lobby = user.welcome.channels[0].clone();
    assert_eq!(lobby.codec.quality, 6);
    boss.session
        .send(ClientMsg::UpdateVServer {
            id: vid,
            name: None,
            enabled: None,
            quota: Some(VServerQuota { max_codec_quality: 3, ..VServerQuota::default() }),
        })
        .unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.id == lobby.id && c.codec.quality == 3)).await;
}

#[tokio::test]
async fn instance_request_floods_are_rate_limited() {
    let server = start_server().await;
    let mut c = join(&server, "flood").await;
    flood(&c, (0..400).map(|_| ClientMsg::ListVServers)).await;
    let reason = next_disconnect(&mut c.events).await;
    assert!(reason.contains("flooding"), "{reason}");
}

#[tokio::test]
async fn lookalike_nicknames_get_a_suffix() {
    let server = start_server().await;
    let _real = join(&server, "Admin").await;
    let fake = join(&server, "\u{0410}dmin").await; // Cyrillic А
    let me = fake.welcome.clients.iter().find(|c| c.id == fake.welcome.your_id).unwrap();
    assert_eq!(me.nickname, "\u{0410}dmin1");
    let lower = join(&server, "admin").await;
    let me = lower.welcome.clients.iter().find(|c| c.id == lower.welcome.your_id).unwrap();
    assert_ne!(me.nickname, "admin", "case-insensitive too");
}

#[tokio::test]
async fn instance_admins_can_be_added_and_removed() {
    let server = start_server().await;
    let (mut boss, _) = join_instance_admin(&server).await;
    boss.session.send(ClientMsg::CreateInstanceKey).unwrap();
    let ServerMsg::InstanceKey { key } = expect_msg(&mut boss.events, |m| matches!(m, ServerMsg::InstanceKey { .. })).await
    else {
        unreachable!()
    };
    let second_id = test_identity();
    let mut second = connect(&server.addr, "zweiter", &second_id, Some(&server.fingerprint), None, None)
        .await
        .unwrap();
    second.session.send(ClientMsg::UseInstanceKey { key: key.clone() }).unwrap();
    expect_msg(&mut second.events, |m| matches!(m, ServerMsg::InstanceAdmin(true))).await;

    boss.session.send(ClientMsg::ListVServers).unwrap();
    let ServerMsg::VServerList { admins, .. } =
        expect_msg(&mut boss.events, |m| matches!(m, ServerMsg::VServerList { admins, .. } if admins.len() == 2)).await
    else {
        unreachable!()
    };
    let second_uid = admins.iter().find(|a| a.name == "zweiter").expect("listed with name").uid.clone();
    assert_eq!(second_uid, second_id.uid());

    // Nobody can remove themselves, so an instance can't lose its last admin by accident.
    second.session.send(ClientMsg::RemoveInstanceAdmin { uid: second_uid.clone() }).unwrap();
    expect_msg(&mut second.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;

    // A key the second admin prepares before being removed must not bring them back.
    second.session.send(ClientMsg::CreateInstanceKey).unwrap();
    let ServerMsg::InstanceKey { key: comeback } =
        expect_msg(&mut second.events, |m| matches!(m, ServerMsg::InstanceKey { .. })).await
    else {
        unreachable!()
    };

    // Removal takes effect immediately, also for the online session.
    boss.session.send(ClientMsg::RemoveInstanceAdmin { uid: second_uid }).unwrap();
    expect_msg(&mut second.events, |m| matches!(m, ServerMsg::InstanceAdmin(false))).await;
    second.session.send(ClientMsg::ListVServers).unwrap();
    expect_msg(&mut second.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
    second.session.send(ClientMsg::UseInstanceKey { key: comeback }).unwrap();
    expect_msg(&mut second.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::NotFound, .. })).await;
    // The used key is gone.
    let mut third = join(&server, "dritter").await;
    third.session.send(ClientMsg::UseInstanceKey { key }).unwrap();
    expect_msg(&mut third.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::NotFound, .. })).await;
}

// ---- chat history ----

async fn history(c: &mut Connected, channel: Option<ChannelId>) -> Vec<HistoryEntry> {
    let ServerMsg::History { entries, .. } =
        expect_msg(&mut c.events, |m| matches!(m, ServerMsg::History { channel: ch, .. } if *ch == channel)).await
    else {
        unreachable!()
    };
    entries
}

#[tokio::test]
async fn server_and_channel_history_reach_later_joiners() {
    let server = start_server().await;
    let mut a = join(&server, "anna").await;
    let lobby = a.welcome.default_channel;
    a.session.send(ClientMsg::SendText { target: TextTarget::Server, text: "an alle".into() }).unwrap();
    a.session.send(ClientMsg::SendText { target: TextTarget::Channel, text: "in der lobby".into() }).unwrap();
    a.session
        .send(ClientMsg::SendText { target: TextTarget::Client(a.welcome.your_id), text: "privat".into() })
        .unwrap();
    for _ in 0..3 {
        expect_msg(&mut a.events, |m| matches!(m, ServerMsg::Text { .. })).await;
    }

    let mut b = join(&server, "bert").await;
    let server_history = history(&mut b, None).await;
    assert_eq!(server_history.len(), 1);
    assert_eq!((server_history[0].from_name.as_str(), server_history[0].text.as_str()), ("anna", "an alle"));
    assert_eq!(server_history[0].from_uid, a.welcome.clients.iter().find(|c| c.id == a.welcome.your_id).unwrap().uid);
    let channel_history = history(&mut b, Some(lobby)).await;
    assert_eq!(channel_history.len(), 1, "private messages are not stored");
    assert_eq!(channel_history[0].text, "in der lobby");
}

#[tokio::test]
async fn joining_a_channel_sends_its_history() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    admin
        .session
        .send(ClientMsg::CreateChannel {
            parent: None,
            name: "Raum".into(),
            topic: String::new(),
            password: None,
            codec: Codec::DEFAULT,
            icon: Icon::Default,
            needed_talk_power: 0,
            access: ChannelAccess::default(),
            lifetime: ChannelLifetime::Permanent,
            style: Default::default(),
        })
        .unwrap();
    let ServerMsg::ChannelCreated(raum) =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelCreated(_))).await
    else {
        unreachable!()
    };
    admin.session.send(ClientMsg::JoinChannel { channel: raum.id, password: None }).unwrap();
    history(&mut admin, Some(raum.id)).await;
    admin.session.send(ClientMsg::SendText { target: TextTarget::Channel, text: "nur im raum".into() }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Text { .. })).await;

    let mut user = join(&server, "user").await;
    let lobby = user.welcome.default_channel;
    let lobby_history = history(&mut user, Some(lobby)).await;
    assert!(lobby_history.is_empty(), "the lobby doesn't get the room's chat");
    user.session.send(ClientMsg::JoinChannel { channel: raum.id, password: None }).unwrap();
    let raum_history = history(&mut user, Some(raum.id)).await;
    assert_eq!(raum_history.len(), 1);
    assert_eq!(raum_history[0].text, "nur im raum");
}

#[tokio::test]
async fn chat_history_can_be_disabled_and_is_cleared() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    admin.session.send(ClientMsg::SendText { target: TextTarget::Server, text: "alt".into() }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Text { .. })).await;
    admin
        .session
        .send(ClientMsg::SetServerSettings(ServerSettingsUpdate { chat_history: false, ..base_update() }))
        .unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ServerUpdated(_))).await;
    admin.session.send(ClientMsg::SendText { target: TextTarget::Server, text: "neu".into() }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Text { .. })).await;
    let mut later = join(&server, "later").await;
    assert!(history(&mut later, None).await.is_empty());
}

#[tokio::test]
async fn chat_history_survives_restart() {
    let dir = std::env::temp_dir().join(format!("foxwave-test-{}", hex_id()));
    let _cleanup = TempDir(dir.clone());
    let config = || Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        data_dir: dir.clone(),
        server_name: "x".into(),
        description: String::new(),
        server_password: None,
        limits: test_limits(),
        reset_settings: false,
        keep_ip_days: None,
        keep_deleted_days: 30,
        channel_files: Default::default(),
    };
    let server = Server::bind(config()).unwrap();
    let addr = server.local_addr().unwrap().to_string();
    let fp = server.fingerprint.clone();
    let flush = server.flush_all();
    let task = tokio::spawn(server.run());
    let mut a = connect(&addr, "anna", &test_identity(), Some(&fp), None, None).await.unwrap();
    a.session.send(ClientMsg::SendText { target: TextTarget::Server, text: "bleibt".into() }).unwrap();
    expect_msg(&mut a.events, |m| matches!(m, ServerMsg::Text { .. })).await;
    tokio::task::spawn_blocking(flush).await.unwrap();
    task.abort();
    drop(a);
    tokio::time::sleep(Duration::from_millis(100)).await;

    let again = Server::bind(config()).unwrap();
    let addr = again.local_addr().unwrap().to_string();
    tokio::spawn(again.run());
    let mut b = connect(&addr, "bert", &test_identity(), Some(&fp), None, None).await.unwrap();
    let entries = history(&mut b, None).await;
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].text, "bleibt");
}

// ---- invites ----

async fn create_invite(c: &mut Connected, lifetime_secs: Option<u64>, max_uses: Option<u32>) -> String {
    c.session
        .send(ClientMsg::CreateInvite { description: "für Max".into(), lifetime_secs, max_uses })
        .unwrap();
    let ServerMsg::InviteCreated { token } =
        expect_msg(&mut c.events, |m| matches!(m, ServerMsg::InviteCreated { .. })).await
    else {
        unreachable!()
    };
    token
}

fn rejected_with(result: Result<Connected, ConnectError>, expected: ErrorCode) {
    match result {
        Err(ConnectError::Rejected { code, .. }) => assert_eq!(code, expected),
        Err(e) => panic!("unexpected error: {e}"),
        Ok(_) => panic!("connection should have been refused"),
    }
}

#[tokio::test]
async fn invites_admit_identities_until_the_password_changes() {
    let server = start_server_with(test_limits(), Some("geheim")).await;
    let fp = Some(server.fingerprint.as_str());
    let mut admin = connect(&server.addr, "admin", &test_identity(), fp, Some("geheim"), None).await.unwrap();
    admin.session.send(ClientMsg::UsePrivilegeKey { key: server.admin_key.clone() }).unwrap();
    let me = admin.welcome.your_id;
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ClientUpdated(x) if x.id == me && x.group == 1)).await;

    let token = create_invite(&mut admin, Some(3600), Some(1)).await;
    let spare = create_invite(&mut admin, None, None).await;
    let guest = test_identity();
    let first = connect(&server.addr, "gast", &guest, fp, None, Some(&token)).await.unwrap();
    drop(first);
    // Admitted for good: no password or invite needed any more.
    connect(&server.addr, "gast", &guest, fp, None, None).await.unwrap();

    // The single use is gone; made-up tokens don't work either.
    rejected_with(connect(&server.addr, "b", &test_identity(), fp, None, Some(&token)).await, ErrorCode::InvalidInvite);
    rejected_with(
        connect(&server.addr, "c", &test_identity(), fp, None, Some(&"ab".repeat(16))).await,
        ErrorCode::InvalidInvite,
    );

    // A new password locks out everyone admitted by invite.
    admin
        .session
        .send(ClientMsg::SetServerSettings(ServerSettingsUpdate {
            password: PasswordChange::Set("neu".into()),
            ..base_update()
        }))
        .unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ServerSettings(_))).await;
    rejected_with(connect(&server.addr, "gast", &guest, fp, None, None).await, ErrorCode::WrongServerPassword);
    // ... and old invite links stop working.
    rejected_with(connect(&server.addr, "d", &test_identity(), fp, None, Some(&spare)).await, ErrorCode::InvalidInvite);
}

#[tokio::test]
async fn invites_need_permission_and_can_be_revoked() {
    let server = start_server_with(test_limits(), Some("geheim")).await;
    let fp = Some(server.fingerprint.as_str());
    let mut user = connect(&server.addr, "u", &test_identity(), fp, Some("geheim"), None).await.unwrap();
    user.session
        .send(ClientMsg::CreateInvite { description: String::new(), lifetime_secs: None, max_uses: None })
        .unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;

    let mut admin = connect(&server.addr, "admin", &test_identity(), fp, Some("geheim"), None).await.unwrap();
    admin.session.send(ClientMsg::UsePrivilegeKey { key: server.admin_key.clone() }).unwrap();
    let me = admin.welcome.your_id;
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ClientUpdated(x) if x.id == me && x.group == 1)).await;

    admin
        .session
        .send(ClientMsg::CreateInvite { description: String::new(), lifetime_secs: Some(0), max_uses: None })
        .unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;

    let token = create_invite(&mut admin, None, None).await;
    let ServerMsg::Invites(list) = expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Invites(_))).await else {
        unreachable!()
    };
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].created_by.as_str(), list[0].expires_at, list[0].uses), ("admin", None, 0));

    // Unlimited invites can be used by several people.
    connect(&server.addr, "a", &test_identity(), fp, None, Some(&token)).await.unwrap();
    connect(&server.addr, "b", &test_identity(), fp, None, Some(&token)).await.unwrap();
    admin.session.send(ClientMsg::ListInvites).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Invites(l) if l.len() == 1 && l[0].uses == 2)).await;

    admin.session.send(ClientMsg::DeleteInvite { token: token.clone() }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Invites(l) if l.is_empty())).await;
    rejected_with(connect(&server.addr, "c", &test_identity(), fp, None, Some(&token)).await, ErrorCode::InvalidInvite);
}

#[tokio::test]
async fn invites_are_ignored_without_server_password() {
    let server = start_server().await;
    let fp = Some(server.fingerprint.as_str());
    connect(&server.addr, "x", &test_identity(), fp, None, Some("ffff")).await.unwrap();
}

// ---- files in chat ----

async fn share_file(c: &mut Connected, target: TextTarget, name: &str, data: &[u8]) -> u64 {
    c.session
        .send(ClientMsg::StartUpload { target, name: name.into(), size: data.len() as u64 })
        .unwrap();
    let ServerMsg::UploadReady { upload } =
        expect_msg(&mut c.events, |m| matches!(m, ServerMsg::UploadReady { .. })).await
    else {
        unreachable!()
    };
    upload
}

async fn download(c: &mut Connected, id: &str) -> Vec<u8> {
    use tokio::io::AsyncReadExt;
    c.session.send(ClientMsg::Download { id: id.into() }).unwrap();
    timeout(Duration::from_secs(5), async {
        loop {
            match c.events.recv().await.expect("event stream ended") {
                Event::File { id: got, size, mut stream } if got == id => {
                    let mut data = Vec::new();
                    (&mut stream).take(size).read_to_end(&mut data).await.unwrap();
                    return data;
                }
                Event::Message(ServerMsg::Error { message, .. }) => panic!("download refused: {message}"),
                _ => {}
            }
        }
    })
    .await
    .expect("timed out waiting for the file")
}

fn attachment_of(msg: ServerMsg) -> Attachment {
    let ServerMsg::Text { attachment: Some(a), .. } = msg else {
        panic!("expected a message with attachment, got {msg:?}")
    };
    a
}

#[tokio::test]
async fn shared_files_reach_the_chat_and_can_be_downloaded() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let mut viewer = join(&server, "viewer").await;

    let mut image = test_png(1);
    image.resize(200_000, 7);
    let token = share_file(&mut admin, TextTarget::Server, "../../etc/Urlaub.png", &image).await;
    admin.session.upload(token, &image[..], image.len() as u64, |_| {}).await.unwrap();
    let got = attachment_of(expect_msg(&mut viewer.events, |m| matches!(m, ServerMsg::Text { .. })).await);
    // Paths are stripped from names; the content decides what counts as image.
    assert_eq!((got.name.as_str(), got.size, got.image), ("Urlaub.png", 200_000, true));
    assert_eq!(download(&mut viewer, &got.id).await, image);

    let doc = b"#!/bin/sh\necho hallo\n".to_vec();
    let token = share_file(&mut admin, TextTarget::Channel, "bild.png", &doc).await;
    admin.session.upload(token, &doc[..], doc.len() as u64, |_| {}).await.unwrap();
    let got = attachment_of(expect_msg(&mut viewer.events, |m| matches!(m, ServerMsg::Text { .. })).await);
    assert!(!got.image, "a script named .png is not an image");

    // Later joiners see the server chat's files in the history.
    let mut late = join(&server, "late").await;
    let entries = history(&mut late, None).await;
    assert_eq!(entries.last().and_then(|e| e.attachment.as_ref()).map(|a| a.name.as_str()), Some("Urlaub.png"));

    // Unknown files are refused.
    viewer.session.send(ClientMsg::Download { id: "0".repeat(32) }).unwrap();
    expect_msg(&mut viewer.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::NotFound, .. })).await;
}

#[tokio::test]
async fn uploads_need_permission_and_respect_the_size_limit() {
    let server = start_server().await;
    let mut user = join(&server, "user").await;
    user.session
        .send(ClientMsg::StartUpload { target: TextTarget::Server, name: "a.txt".into(), size: 10 })
        .unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;

    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    admin
        .session
        .send(ClientMsg::StartUpload { target: TextTarget::Server, name: "big.bin".into(), size: 9 * 1024 * 1024 })
        .unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::LimitReached, .. })).await;

    // A token is only good for its own client.
    let token = share_file(&mut admin, TextTarget::Server, "a.txt", b"hallo").await;
    let stolen = user.session.upload(token, &b"boese"[..], 5, |_| {}).await;
    let posted = timeout(
        Duration::from_millis(500),
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Text { .. })),
    )
    .await;
    assert!(posted.is_err() || stolen.is_err(), "upload with someone else's token was accepted");
}

#[tokio::test]
async fn fingerprint_probe_sends_nothing() {
    let server = start_server().await;
    assert_eq!(fetch_fingerprint(&server.addr).await.unwrap(), server.fingerprint);
    // The probe never registered as a client.
    let c = join(&server, "x").await;
    assert_eq!(c.welcome.clients.len(), 1);
}

// ---- talk power, channel access, profiles ----

async fn voice_within(c: &mut Connected, wait: Duration) -> bool {
    timeout(wait, async {
        loop {
            if let Event::Voice(_) = c.events.recv().await.unwrap() {
                return;
            }
        }
    })
    .await
    .is_ok()
}

async fn new_channel(admin: &mut Connected, name: &str, needed_talk_power: u32, access: ChannelAccess) -> ChannelId {
    admin
        .session
        .send(ClientMsg::CreateChannel {
            parent: None,
            name: name.into(),
            topic: String::new(),
            password: None,
            codec: Codec::DEFAULT,
            icon: Icon::Default,
            needed_talk_power,
            access,
            lifetime: ChannelLifetime::Permanent,
            style: Default::default(),
        })
        .unwrap();
    let ServerMsg::ChannelCreated(info) =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelCreated(c) if c.name == name)).await
    else {
        unreachable!()
    };
    info.id
}

async fn enter(c: &mut Connected, channel: ChannelId) {
    let me = c.welcome.your_id;
    c.session.send(ClientMsg::JoinChannel { channel, password: None }).unwrap();
    expect_msg(&mut c.events, |m| matches!(m, ServerMsg::ClientUpdated(x) if x.id == me && x.channel == channel)).await;
}

#[tokio::test]
async fn talk_power_and_talk_requests() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let stage = new_channel(&mut admin, "Bühne", 50, ChannelAccess::default()).await;
    let mut speaker = join(&server, "sprecher").await;
    let mut listener = join(&server, "hoerer").await;
    let speaker_id = speaker.welcome.your_id;
    enter(&mut speaker, stage).await;
    enter(&mut listener, stage).await;

    // Normal users have talk power 0: not heard in a channel that needs 50.
    speaker.session.send_voice(1, 0, b"x").unwrap();
    assert!(!voice_within(&mut listener, Duration::from_millis(400)).await);

    speaker.session.send(ClientMsg::RequestTalk { message: Some("darf ich?".into()) }).unwrap();
    expect_msg(&mut admin.events, |m| {
        matches!(m, ServerMsg::ClientUpdated(c) if c.id == speaker_id && c.talk_request.as_deref() == Some("darf ich?"))
    })
    .await;
    // Normal users can't grant it.
    listener.session.send(ClientMsg::SetTalker { client: speaker_id, talker: true }).unwrap();
    expect_msg(&mut listener.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;

    admin.session.send(ClientMsg::SetTalker { client: speaker_id, talker: true }).unwrap();
    expect_msg(&mut speaker.events, |m| {
        matches!(m, ServerMsg::ClientUpdated(c) if c.id == speaker_id && c.talker && c.talk_request.is_none())
    })
    .await;
    speaker.session.send_voice(2, 0, b"y").unwrap();
    assert!(voice_within(&mut listener, Duration::from_secs(5)).await);

    // The permission ends when leaving the channel.
    let lobby = speaker.welcome.default_channel;
    enter(&mut speaker, lobby).await;
    speaker.session.send(ClientMsg::JoinChannel { channel: stage, password: None }).unwrap();
    expect_msg(&mut speaker.events, |m| {
        matches!(m, ServerMsg::ClientUpdated(c) if c.id == speaker_id && c.channel == stage && !c.talker)
    })
    .await;
}

#[tokio::test]
async fn channel_access_by_group() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let only_mods = ChannelAccess { join: Some(vec![2]), ..ChannelAccess::default() };
    let intern = new_channel(&mut admin, "Intern", 0, only_mods).await;
    let read_only = ChannelAccess { text: Some(vec![]), ..ChannelAccess::default() };
    let news = new_channel(&mut admin, "News", 0, read_only).await;

    let mut user = join(&server, "user").await;
    user.session.send(ClientMsg::JoinChannel { channel: intern, password: None }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
    // Admins are never restricted.
    enter(&mut admin, intern).await;

    enter(&mut user, news).await;
    user.session.send(ClientMsg::SendText { target: TextTarget::Channel, text: "hallo".into() }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;

    // The default channel must stay open to everyone.
    let lobby = admin.welcome.default_channel;
    admin
        .session
        .send(ClientMsg::EditChannel {
            channel: lobby,
            name: None,
            topic: None,
            password: None,
            codec: None,
            icon: None,
            needed_talk_power: None,
            access: Some(ChannelAccess { join: Some(vec![1]), ..ChannelAccess::default() }),
            lifetime: None,
            style: None,
        })
        .unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;

    // Deleting a group removes it from access lists.
    admin.session.send(ClientMsg::DeleteGroup { group: 2 }).unwrap();
    expect_msg(&mut admin.events, |m| {
        matches!(m, ServerMsg::ChannelUpdated(c) if c.id == intern && c.access.join.as_deref() == Some(&[][..]))
    })
    .await;
}

#[tokio::test]
async fn profiles_with_status_text_and_picture() {
    let server = start_server().await;
    let mut a = join(&server, "anna").await;
    let mut b = join(&server, "bernd").await;
    let a_id = a.welcome.your_id;
    let picture = test_png(3);
    a.session
        .send(ClientMsg::SetProfile {
            status: "Zocke gerade".into(),
            about: "Hallo!\nIch bin Anna.".into(),
            avatar: Some(picture.clone()),
        })
        .unwrap();
    let ServerMsg::ClientUpdated(info) = expect_msg(&mut b.events, |m| {
        matches!(m, ServerMsg::ClientUpdated(c) if c.id == a_id && c.avatar.is_some())
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(info.status, "Zocke gerade");
    let avatar = info.avatar.unwrap();

    b.session.send(ClientMsg::GetAvatar { id: avatar.clone() }).unwrap();
    let ServerMsg::AvatarData { data, .. } =
        expect_msg(&mut b.events, |m| matches!(m, ServerMsg::AvatarData { .. })).await
    else {
        unreachable!()
    };
    assert_eq!(data, picture);
    b.session.send(ClientMsg::GetProfile { client: a_id }).unwrap();
    let ServerMsg::Profile { about, .. } = expect_msg(&mut b.events, |m| matches!(m, ServerMsg::Profile { .. })).await
    else {
        unreachable!()
    };
    assert_eq!(about, "Hallo!\nIch bin Anna.");

    // Only small PNG/JPEG pictures.
    a.session
        .send(ClientMsg::SetProfile {
            status: String::new(),
            about: String::new(),
            avatar: Some(b"<svg xmlns='http://www.w3.org/2000/svg'/>".to_vec()),
        })
        .unwrap();
    expect_msg(&mut a.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;

    // Pictures of clients who left are gone.
    drop(a);
    expect_msg(&mut b.events, |m| matches!(m, ServerMsg::ClientLeft { .. })).await;
    b.session.send(ClientMsg::GetAvatar { id: avatar }).unwrap();
    expect_msg(&mut b.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::NotFound, .. })).await;
}

#[tokio::test]
async fn away_clients_are_not_heard() {
    let server = start_server().await;
    let a = join(&server, "anna").await;
    let mut b = join(&server, "bernd").await;
    let a_id = a.welcome.your_id;
    a.session.send(ClientMsg::SetAway { message: Some("Bin essen".into()) }).unwrap();
    expect_msg(&mut b.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == a_id && c.away.is_some())).await;
    a.session.send_voice(1, 0, b"x").unwrap();
    assert!(!voice_within(&mut b, Duration::from_millis(400)).await);

    a.session.send(ClientMsg::SetAway { message: None }).unwrap();
    expect_msg(&mut b.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == a_id && c.away.is_none())).await;
    a.session.send_voice(2, 0, b"y").unwrap();
    assert!(voice_within(&mut b, Duration::from_secs(5)).await);
}

#[tokio::test]
async fn silent_channels_silence_even_admins() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let afk = new_channel(&mut admin, "AFK", SILENT_CHANNEL, ChannelAccess::default()).await;
    let mut listener = join(&server, "hoerer").await;
    enter(&mut admin, afk).await;
    enter(&mut listener, afk).await;
    let admin_id = admin.welcome.your_id;
    // Not even a granted permission helps.
    admin.session.send(ClientMsg::SetTalker { client: admin_id, talker: true }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == admin_id && c.talker)).await;
    admin.session.send_voice(1, 0, b"x").unwrap();
    assert!(!voice_within(&mut listener, Duration::from_millis(400)).await);
    listener.session.send(ClientMsg::RequestTalk { message: Some("hallo".into()) }).unwrap();
    expect_msg(&mut listener.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;
}

async fn members(c: &mut Connected, group: GroupId) -> Vec<GroupMember> {
    c.session.send(ClientMsg::ListGroupMembers { group }).unwrap();
    let ServerMsg::GroupMembers { members, .. } =
        expect_msg(&mut c.events, |m| matches!(m, ServerMsg::GroupMembers { group: g, .. } if *g == group)).await
    else {
        unreachable!()
    };
    members
}

#[tokio::test]
async fn group_members_are_listed_and_managed_offline() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let mod_id = test_identity();
    let moderator = connect(&server.addr, "moddi", &mod_id, Some(&server.fingerprint), None, None).await.unwrap();
    let mod_client = moderator.welcome.your_id;
    admin.session.send(ClientMsg::SetClientGroup { client: mod_client, group: 2 }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == mod_client && c.group == 2)).await;

    let list = members(&mut admin, 2).await;
    assert_eq!(list.len(), 1);
    assert_eq!((list[0].nickname.as_str(), list[0].online), ("moddi", true));

    // Still listed while offline, and can be taken out of the group then.
    moderator.session.close();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ClientLeft { id, .. } if *id == mod_client)).await;
    let list = members(&mut admin, 2).await;
    assert_eq!((list[0].uid.as_str(), list[0].online), (mod_id.uid().as_str(), false));
    admin.session.send(ClientMsg::SetUserGroup { uid: mod_id.uid(), group: 3 }).unwrap();
    assert!(members(&mut admin, 2).await.is_empty());

    // Normal users may not look.
    let mut user = join(&server, "user").await;
    user.session.send(ClientMsg::ListGroupMembers { group: 1 }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
}

#[tokio::test]
async fn admins_restyle_their_own_group_but_not_its_rights() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    admin
        .session
        .send(ClientMsg::EditGroup {
            group: 1,
            name: Some("Chef".into()),
            permissions: None,
            talk_power: Some(80),
            icon: Some(Icon::Builtin("crown".into())),
        })
        .unwrap();
    expect_msg(&mut admin.events, |m| {
        matches!(m, ServerMsg::GroupUpdated(g) if g.id == 1 && g.name == "Chef" && g.icon == Icon::Builtin("crown".into()))
    })
    .await;
    admin
        .session
        .send(ClientMsg::EditGroup { group: 1, name: None, permissions: Some(Permissions::TALK), talk_power: None, icon: None })
        .unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
}

// ---- channel groups ----

#[tokio::test]
async fn channel_admins_rule_their_channel_only() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let clan = new_channel(&mut admin, "Clan", 0, ChannelAccess::default()).await;
    let lobby = admin.welcome.default_channel;
    let leader_id = test_identity();
    let mut leader = connect(&server.addr, "leader", &leader_id, Some(&server.fingerprint), None, None).await.unwrap();
    let mut member = join(&server, "member").await;
    let member_id = member.welcome.your_id;

    // Normal users can't hand out channel groups...
    member.session.send(ClientMsg::SetChannelGroup { channel: clan, uid: leader_id.uid(), group: 2 }).unwrap();
    expect_msg(&mut member.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;

    // ... until they are channel admin of one.
    admin.session.send(ClientMsg::SetChannelGroup { channel: clan, uid: leader_id.uid(), group: 1 }).unwrap();
    expect_msg(&mut leader.events, |m| matches!(m, ServerMsg::MyChannelGroups(l) if l == &vec![(clan, 1)])).await;

    // Inside the clan channel: edit it, create a subchannel, assign operators.
    leader
        .session
        .send(ClientMsg::EditChannel {
            channel: clan,
            name: None,
            topic: Some("Nur für uns".into()),
            password: None,
            codec: None,
            icon: None,
            needed_talk_power: None,
            access: None,
            lifetime: None,
            style: None,
        })
        .unwrap();
    expect_msg(&mut leader.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.id == clan && c.topic == "Nur für uns")).await;
    leader
        .session
        .send(ClientMsg::CreateChannel {
            parent: Some(clan),
            name: "Taktik".into(),
            topic: String::new(),
            password: None,
            codec: Codec::DEFAULT,
            icon: Icon::Default,
            needed_talk_power: 0,
            access: ChannelAccess::default(),
            lifetime: ChannelLifetime::Permanent,
            style: Default::default(),
        })
        .unwrap();
    expect_msg(&mut leader.events, |m| matches!(m, ServerMsg::ChannelCreated(c) if c.name == "Taktik")).await;

    enter(&mut member, clan).await;
    let member_uid = member.welcome.clients.iter().find(|c| c.id == member_id).unwrap().uid.clone();
    leader.session.send(ClientMsg::SetChannelGroup { channel: clan, uid: member_uid.clone(), group: 2 }).unwrap();
    expect_msg(&mut member.events, |m| {
        matches!(m, ServerMsg::ClientUpdated(c) if c.id == member_id && c.channel_group == 2)
    })
    .await;
    leader.session.send(ClientMsg::ListChannelGroupMembers { channel: clan }).unwrap();
    expect_msg(&mut leader.events, |m| {
        // The admin (who created it), the leader and the member.
        matches!(m, ServerMsg::ChannelGroupMembers { channel, members } if *channel == clan && members.len() == 3)
    })
    .await;
    // Back to guest, then out of the channel.
    leader.session.send(ClientMsg::SetChannelGroup { channel: clan, uid: member_uid, group: 3 }).unwrap();
    expect_msg(&mut member.events, |m| {
        matches!(m, ServerMsg::ClientUpdated(c) if c.id == member_id && c.channel_group == 3)
    })
    .await;
    leader.session.send(ClientMsg::KickFromChannel { client: member_id, reason: "Training".into() }).unwrap();
    expect_msg(&mut member.events, |m| {
        matches!(m, ServerMsg::ClientUpdated(c) if c.id == member_id && c.channel == lobby)
    })
    .await;
    expect_msg(&mut member.events, |m| matches!(m, ServerMsg::KickedFromChannel { reason, .. } if reason == "Training")).await;

    // Outside the clan channel nothing changed.
    leader
        .session
        .send(ClientMsg::EditChannel {
            channel: lobby,
            name: None,
            topic: Some("gekapert".into()),
            password: None,
            codec: None,
            icon: None,
            needed_talk_power: None,
            access: None,
            lifetime: None,
            style: None,
        })
        .unwrap();
    expect_msg(&mut leader.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
    leader.session.send(ClientMsg::MoveClient { client: member_id, channel: clan }).unwrap();
    expect_msg(&mut leader.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
}

#[tokio::test]
async fn channel_groups_are_managed_like_server_groups() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    assert_eq!(admin.welcome.channel_groups.len(), 3);
    admin
        .session
        .send(ClientMsg::CreateChannelGroup {
            name: "Trainer".into(),
            // Server-wide rights are dropped: channel groups only grant channel rights.
            permissions: Permissions::GRANT_TALK.union(Permissions::BAN_CLIENTS),
            talk_power: 30,
            icon: Icon::Builtin("trophy".into()),
        })
        .unwrap();
    let ServerMsg::ChannelGroupCreated(g) =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelGroupCreated(_))).await
    else {
        unreachable!()
    };
    assert_eq!(g.permissions, Permissions::GRANT_TALK);
    admin.session.send(ClientMsg::DeleteChannelGroup { group: 3 }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;
    admin.session.send(ClientMsg::DeleteChannelGroup { group: g.id }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelGroupDeleted { id } if *id == g.id)).await;

    // Normal users can't touch channel group definitions.
    let mut user = join(&server, "user").await;
    user.session.send(ClientMsg::DeleteChannelGroup { group: 2 }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
}

#[tokio::test]
async fn channels_can_be_reordered_and_nested() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let a = new_channel(&mut admin, "A", 0, ChannelAccess::default()).await;
    let b = new_channel(&mut admin, "B", 0, ChannelAccess::default()).await;
    let lobby = admin.welcome.default_channel;

    // B first at the top level.
    admin.session.send(ClientMsg::MoveChannel { channel: b, parent: None, after: None }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.id == b && c.order == 0)).await;
    // A into B, then out again after the lobby.
    admin.session.send(ClientMsg::MoveChannel { channel: a, parent: Some(b), after: None }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.id == a && c.parent == Some(b))).await;
    admin.session.send(ClientMsg::MoveChannel { channel: a, parent: None, after: Some(lobby) }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.id == a && c.parent.is_none())).await;

    // Not into itself or its own subchannel. (Pause: channel changes are rate limited.)
    tokio::time::sleep(Duration::from_secs(4)).await;
    admin.session.send(ClientMsg::MoveChannel { channel: a, parent: Some(b), after: None }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.id == a && c.parent == Some(b))).await;
    admin.session.send(ClientMsg::MoveChannel { channel: b, parent: Some(a), after: None }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;

    // Normal users can't move channels.
    let mut user = join(&server, "user").await;
    user.session.send(ClientMsg::MoveChannel { channel: b, parent: None, after: None }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
}

#[tokio::test]
async fn client_database_remembers_visits() {
    let server = start_server().await;
    let anna_id = test_identity();
    let anna = connect(&server.addr, "anna", &anna_id, Some(&server.fingerprint), None, None).await.unwrap();
    anna.session.close();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let anna = connect(&server.addr, "anna", &anna_id, Some(&server.fingerprint), None, None).await.unwrap();
    let mut admin = join_admin(&server, "admin", &test_identity()).await;

    admin.session.send(ClientMsg::ListKnownClients { query: "ann".into(), offset: 0 }).unwrap();
    let ServerMsg::KnownClients { total, entries, .. } =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::KnownClients { .. })).await
    else {
        unreachable!()
    };
    assert_eq!(total, 1);
    let e = &entries[0];
    assert_eq!((e.nickname.as_str(), e.uid.as_str(), e.connections, e.online), ("anna", anna_id.uid().as_str(), 2, true));
    assert_eq!(e.last_ip.as_deref(), Some("127.0.0.1"));
    assert!(e.first_seen <= e.last_seen);
    drop(anna);

    // Normal users don't get to see it.
    let mut user = join(&server, "user").await;
    user.session.send(ClientMsg::ListKnownClients { query: String::new(), offset: 0 }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
}

#[tokio::test]
async fn client_database_can_skip_addresses() {
    // keep_ip_days = 0: the operator doesn't want addresses stored at all.
    let server = start_server_keeping_ips(test_limits(), None, Some(0)).await;
    let _anna = join(&server, "anna").await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    admin.session.send(ClientMsg::ListKnownClients { query: "anna".into(), offset: 0 }).unwrap();
    let ServerMsg::KnownClients { entries, .. } =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::KnownClients { .. })).await
    else {
        unreachable!()
    };
    assert_eq!(entries[0].last_ip.as_deref(), Some(""));
}

fn open_db(dir: &std::path::Path) -> rusqlite::Connection {
    rusqlite::Connection::open(dir.join("foxwave.db")).unwrap()
}

/// A `server.json` as written by versions before virtual servers.
const OLD_SERVER_JSON: &str = r#"{
  "channels": {
    "1": {"id": 1, "parent": null, "name": "Lobby", "topic": "", "password": null, "order": 0},
    "2": {"id": 2, "parent": null, "name": "Spiele", "topic": "", "password": null, "order": 1}
  },
  "groups": {
    "1": {"id": 1, "name": "Admin", "permissions": 4294967295},
    "3": {"id": 3, "name": "Normal", "permissions": 3}
  },
  "users": {"abc": {"group": 1, "last_nickname": "chef"}},
  "privilege_keys": [],
  "default_channel": 1,
  "default_group": 3,
  "next_channel_id": 3,
  "settings": {
    "name": "Mein alter Server", "description": "", "max_clients": 32, "max_channels": 100,
    "min_security_level": 8, "password": null
  }
}"#;

/// Sends a message and returns its id (from the copy the sender gets back).
async fn say(c: &mut Connected, target: TextTarget, text: &str) -> MessageId {
    c.session.send(ClientMsg::SendText { target, text: text.into() }).unwrap();
    let ServerMsg::Text { id, .. } =
        expect_msg(&mut c.events, |m| matches!(m, ServerMsg::Text { text: t, .. } if t == text)).await
    else {
        unreachable!()
    };
    id
}

#[tokio::test]
async fn own_messages_can_be_edited_and_deleted() {
    let server = start_server().await;
    let mut anna = join(&server, "anna").await;
    let mut bert = join(&server, "bert").await;
    let first = say(&mut anna, TextTarget::Server, "erste").await;
    let second = say(&mut anna, TextTarget::Server, "zweite").await;
    assert!(second > first);

    // Editing: everyone gets the new text, later joiners see it marked.
    anna.session.send(ClientMsg::EditMessage { id: first, text: "erste (korrigiert)".into() }).unwrap();
    expect_msg(&mut bert.events, |m| matches!(m, ServerMsg::MessageEdited { id, text } if *id == first && text == "erste (korrigiert)")).await;
    // Not someone else's.
    bert.session.send(ClientMsg::EditMessage { id: first, text: "gefälscht".into() }).unwrap();
    expect_msg(&mut bert.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
    // Normal users can't delete others' messages either.
    bert.session.send(ClientMsg::DeleteMessage { id: second }).unwrap();
    expect_msg(&mut bert.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;

    // Deleting one's own: it just disappears, for everyone and from the history.
    anna.session.send(ClientMsg::DeleteMessage { id: second }).unwrap();
    expect_msg(&mut bert.events, |m| matches!(m, ServerMsg::MessageRemoved { id, removed_by: None } if *id == second)).await;
    let mut carl = join(&server, "carl").await;
    let h = history(&mut carl, None).await;
    assert_eq!(h.len(), 1);
    assert_eq!((h[0].id, h[0].text.as_str(), h[0].edited), (first, "erste (korrigiert)", true));
}

#[tokio::test]
async fn moderators_remove_messages_of_lower_ranks_only() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let mut moddi = join(&server, "moddi").await;
    let mod_client = moddi.welcome.your_id;
    admin.session.send(ClientMsg::SetClientGroup { client: mod_client, group: 2 }).unwrap();
    expect_msg(&mut moddi.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == mod_client && c.group == 2)).await;
    let mut user = join(&server, "user").await;
    let lobby = user.welcome.default_channel;

    let rude = say(&mut user, TextTarget::Channel, "unpassend").await;
    moddi.session.send(ClientMsg::DeleteMessage { id: rude }).unwrap();
    expect_msg(&mut user.events, |m| {
        matches!(m, ServerMsg::MessageRemoved { id, removed_by: Some(by) } if *id == rude && by == "moddi")
    })
    .await;
    // The history keeps a note instead of the text; it can't be edited any more.
    user.session.send(ClientMsg::EditMessage { id: rude, text: "doch nicht".into() }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;
    let mut later = join(&server, "later").await;
    history(&mut later, None).await;
    let h = history(&mut later, Some(lobby)).await;
    assert_eq!((h[0].text.as_str(), h[0].removed_by.as_deref()), ("", Some("moddi")));

    // Not the admin's messages, and not private messages.
    let boss = say(&mut admin, TextTarget::Server, "vom chef").await;
    moddi.session.send(ClientMsg::DeleteMessage { id: boss }).unwrap();
    expect_msg(&mut moddi.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
    let me = user.welcome.your_id;
    let private = say(&mut user, TextTarget::Client(me), "notiz").await;
    moddi.session.send(ClientMsg::DeleteMessage { id: private }).unwrap();
    expect_msg(&mut moddi.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
}

fn create_msg(name: &str, parent: Option<ChannelId>, lifetime: ChannelLifetime) -> ClientMsg {
    ClientMsg::CreateChannel {
        parent,
        name: name.into(),
        topic: String::new(),
        password: None,
        codec: Codec::DEFAULT,
        icon: Icon::Default,
        needed_talk_power: 0,
        access: ChannelAccess::default(),
        lifetime,
        style: Default::default(),
    }
}

async fn created(c: &mut Connected, name: &str) -> ChannelInfo {
    let ServerMsg::ChannelCreated(info) =
        expect_msg(&mut c.events, |m| matches!(m, ServerMsg::ChannelCreated(ch) if ch.name == name)).await
    else {
        unreachable!()
    };
    info
}

#[tokio::test]
async fn temporary_channels_go_once_empty() {
    let server = start_server().await;
    let mut user = join(&server, "user").await;
    let me = user.welcome.your_id;
    let lobby = user.welcome.default_channel;

    // Normal users may only create temporary channels, and land in them.
    user.session.send(create_msg("Fest", None, ChannelLifetime::Permanent)).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
    user.session.send(create_msg("Runde", None, ChannelLifetime::Temporary)).unwrap();
    let temp = created(&mut user, "Runde").await;
    assert_eq!(temp.lifetime, ChannelLifetime::Temporary);
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == me && c.channel == temp.id)).await;

    // A subchannel keeps it alive; leaving both deletes both.
    user.session.send(create_msg("Ecke", Some(temp.id), ChannelLifetime::Temporary)).unwrap();
    let sub = created(&mut user, "Ecke").await;
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == me && c.channel == sub.id)).await;
    user.session.send(ClientMsg::JoinChannel { channel: lobby, password: None }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ChannelDeleted { id } if *id == sub.id)).await;
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ChannelDeleted { id } if *id == temp.id)).await;
}

#[tokio::test]
async fn only_permanent_channels_are_stored() {
    let dir = std::env::temp_dir().join(format!("foxwave-test-{}", hex_id()));
    let _cleanup = TempDir(dir.clone());
    let config = || Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        data_dir: dir.clone(),
        server_name: "x".into(),
        description: String::new(),
        server_password: None,
        limits: test_limits(),
        reset_settings: false,
        keep_ip_days: None,
        keep_deleted_days: 30,
        channel_files: Default::default(),
    };
    let server = Server::bind(config()).unwrap();
    let ts = TestServer {
        farewell: None,
        addr: server.local_addr().unwrap().to_string(),
        fingerprint: server.fingerprint.clone(),
        admin_key: server.admin_key.clone().unwrap(),
        instance_key: String::new(),
        dir: TempDir(std::path::PathBuf::from("/nonexistent")),
    };
    let persister = server.persister();
    let task = tokio::spawn(server.run());
    let mut admin = join_admin(&ts, "admin", &test_identity()).await;
    let lobby = admin.welcome.default_channel;

    admin.session.send(create_msg("Fest", None, ChannelLifetime::Permanent)).unwrap();
    created(&mut admin, "Fest").await;
    admin.session.send(create_msg("Bis Neustart", None, ChannelLifetime::SemiPermanent)).unwrap();
    let semi = created(&mut admin, "Bis Neustart").await;
    // Nothing that outlives its parent, and the default channel stays permanent.
    admin.session.send(create_msg("Darunter", Some(semi.id), ChannelLifetime::Permanent)).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;
    tokio::time::sleep(Duration::from_secs(4)).await; // channel changes are rate limited
    admin
        .session
        .send(ClientMsg::EditChannel {
            channel: lobby,
            name: None,
            topic: None,
            password: None,
            codec: None,
            icon: None,
            needed_talk_power: None,
            access: None,
            lifetime: Some(ChannelLifetime::Temporary),
            style: None,
        })
        .unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;

    persister.flush();
    task.abort();
    drop(admin);
    tokio::time::sleep(Duration::from_millis(100)).await;
    let names: Vec<String> = open_db(&dir)
        .prepare("SELECT name FROM channels ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(names, vec!["Lobby", "Fest"]);
}

// ---- files in channels ----

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(data))
}

async fn channel_files(c: &mut Connected, channel: ChannelId) -> Vec<ChannelFileInfo> {
    c.session.send(ClientMsg::ListChannelFiles { channel }).unwrap();
    let ServerMsg::ChannelFiles { entries, .. } =
        expect_msg(&mut c.events, |m| matches!(m, ServerMsg::ChannelFiles { channel: ch, .. } if *ch == channel)).await
    else {
        unreachable!()
    };
    entries
}

/// Uploads into a channel; `sha256` may be wrong on purpose.
async fn put_file(c: &mut Connected, channel: ChannelId, folder: Option<FileEntryId>, name: &str, data: &[u8], sha256: String) {
    c.session
        .send(ClientMsg::StartChannelUpload { channel, folder, name: name.into(), size: data.len() as u64, sha256 })
        .unwrap();
    let ServerMsg::ChannelUploadReady { upload } =
        expect_msg(&mut c.events, |m| matches!(m, ServerMsg::ChannelUploadReady { .. })).await
    else {
        unreachable!()
    };
    c.session.upload(upload, data, data.len() as u64, |_| {}).await.unwrap();
}

async fn get_file(c: &mut Connected, channel: ChannelId, id: FileEntryId, offset: u64) -> Vec<u8> {
    use tokio::io::AsyncReadExt;
    c.session.send(ClientMsg::DownloadChannelFile { channel, id, offset }).unwrap();
    let want = channel_file_stream_id(id);
    timeout(Duration::from_secs(5), async {
        loop {
            match c.events.recv().await.expect("event stream ended") {
                Event::File { id: got, size, mut stream } if got == want => {
                    let mut data = Vec::new();
                    (&mut stream).take(size).read_to_end(&mut data).await.unwrap();
                    return data;
                }
                Event::Message(ServerMsg::Error { message, .. }) => panic!("download refused: {message}"),
                _ => {}
            }
        }
    })
    .await
    .expect("timed out waiting for the file")
}

#[tokio::test]
async fn channel_files_upload_browse_resume_and_rights() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let mut user = join(&server, "user").await;
    let lobby = admin.welcome.default_channel;
    assert!(admin.welcome.server.channel_files);

    // A folder, and a file in it, checked against its checksum.
    admin.session.send(ClientMsg::CreateFileFolder { channel: lobby, parent: None, name: "Mods".into() }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ChannelFilesChanged { channel } if *channel == lobby)).await;
    let folder = channel_files(&mut admin, lobby).await[0].id;
    let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    put_file(&mut admin, lobby, Some(folder), "pack.zip", &data, sha256_hex(&data)).await;
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ChannelFilesChanged { .. })).await;

    // Normal users see and download (also from the middle, to resume) ...
    let list = channel_files(&mut user, lobby).await;
    let file = list.iter().find(|e| e.name == "pack.zip").unwrap();
    assert_eq!((file.parent, file.size, file.sha256.clone()), (Some(folder), data.len() as u64, sha256_hex(&data)));
    assert_eq!(get_file(&mut user, lobby, file.id, 0).await, data);
    assert_eq!(get_file(&mut user, lobby, file.id, 150_000).await, data[150_000..]);
    // ... but may not upload or delete others' files.
    user.session
        .send(ClientMsg::StartChannelUpload { channel: lobby, folder: None, name: "x".into(), size: 1, sha256: "0".repeat(64) })
        .unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
    user.session.send(ClientMsg::DeleteChannelFile { channel: lobby, id: folder }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;

    // A damaged upload doesn't stay; the same name twice isn't allowed.
    put_file(&mut admin, lobby, None, "kaputt.bin", b"hallo", sha256_hex(b"anders")).await;
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { message, .. } if message.contains("Prüfsumme"))).await;
    admin
        .session
        .send(ClientMsg::CreateFileFolder { channel: lobby, parent: None, name: "mods".into() })
        .unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::NameInUse, .. })).await;
    assert_eq!(channel_files(&mut admin, lobby).await.len(), 2);

    // Deleting the folder takes its content along.
    admin.session.send(ClientMsg::DeleteChannelFile { channel: lobby, id: folder }).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelFilesChanged { .. })).await;
    assert!(channel_files(&mut admin, lobby).await.is_empty());

    // The server admin can turn it off.
    let mut off = base_update();
    off.default_channel = lobby;
    off.channel_files = false;
    admin.session.send(ClientMsg::SetServerSettings(off)).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ServerUpdated(info) if !info.channel_files)).await;
    user.session.send(ClientMsg::ListChannelFiles { channel: lobby }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
}

#[tokio::test]
async fn uploads_running_at_once_cannot_exceed_the_quota_together() {
    use tokio::io::AsyncWriteExt;
    let server = start_server().await;
    let (mut boss, _) = join_instance_admin(&server).await;
    let quota = VServerQuota { channel_files_bytes: 1000, ..VServerQuota::default() };
    boss.session.send(ClientMsg::UpdateVServer { id: 1, name: None, enabled: None, quota: Some(quota) }).unwrap();
    expect_msg(&mut boss.events, |m| matches!(m, ServerMsg::VServerList { .. })).await;
    let lobby = boss.welcome.default_channel;
    let mut other = join_admin(&server, "admin", &test_identity()).await;

    // The first upload stops halfway; its space stays set aside.
    let data = [7u8; 700];
    let start = |name: &str| ClientMsg::StartChannelUpload {
        channel: lobby,
        folder: None,
        name: name.into(),
        size: 700,
        sha256: sha256_hex(&data),
    };
    boss.session.send(start("a.bin")).unwrap();
    let ServerMsg::ChannelUploadReady { upload } =
        expect_msg(&mut boss.events, |m| matches!(m, ServerMsg::ChannelUploadReady { .. })).await
    else {
        unreachable!()
    };
    let (mut feed, reader) = tokio::io::duplex(1024);
    feed.write_all(&data[..300]).await.unwrap();
    let session = boss.session.clone();
    let sending = tokio::spawn(async move { session.upload(upload, reader, 700, |_| {}).await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    other.session.send(start("b.bin")).unwrap();
    expect_msg(&mut other.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::LimitReached, .. })).await;

    // It still arrives whole, and an aborted one gives its space back.
    feed.write_all(&data[300..]).await.unwrap();
    sending.await.unwrap().unwrap();
    expect_msg(&mut boss.events, |m| matches!(m, ServerMsg::ChannelFilesChanged { .. })).await;
    let id = channel_files(&mut boss, lobby).await[0].id;
    boss.session.send(ClientMsg::DeleteChannelFile { channel: lobby, id }).unwrap();
    expect_msg(&mut other.events, |m| matches!(m, ServerMsg::ChannelFilesChanged { .. })).await;
    put_file(&mut other, lobby, None, "b.bin", &data, "0".repeat(64)).await;
    expect_msg(&mut other.events, |m| matches!(m, ServerMsg::Error { message, .. } if message.contains("Prüfsumme"))).await;
    put_file(&mut other, lobby, None, "b.bin", &data, sha256_hex(&data)).await;
    expect_msg(&mut other.events, |m| matches!(m, ServerMsg::ChannelFilesChanged { .. })).await;
}

#[tokio::test]
async fn access_lists_also_cover_editing_and_moving() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let room = new_channel(&mut admin, "Raum", 0, ChannelAccess::default()).await;
    let closed = ChannelAccess { subchannels: Some(vec![]), ..ChannelAccess::default() };
    let parent = new_channel(&mut admin, "Bereich", 0, closed).await;

    let mut user = join(&server, "user").await;
    enter(&mut user, room).await;
    let msg = say(&mut user, TextTarget::Channel, "hallo").await;
    // From now on nobody but admins writes here, so nobody edits either.
    let edit = |channel, access, password| ClientMsg::EditChannel {
        channel,
        name: None,
        topic: None,
        password,
        codec: None,
        icon: None,
        needed_talk_power: None,
        access,
        lifetime: None,
        style: None,
    };
    let read_only = ChannelAccess { text: Some(vec![]), ..ChannelAccess::default() };
    admin.session.send(edit(room, Some(read_only), None)).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.id == room)).await;
    user.session.send(ClientMsg::EditMessage { id: msg, text: "anders".into() }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;

    // A moderator may move channels, but not below one closed for them.
    let me = user.welcome.your_id;
    admin.session.send(ClientMsg::SetClientGroup { client: me, group: 2 }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == me && c.group == 2)).await;
    user.session.send(ClientMsg::MoveChannel { channel: room, parent: Some(parent), after: None }).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;

    // Setting and removing a password.
    admin.session.send(edit(room, None, Some(Some("geheim".into())))).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.id == room && c.has_password)).await;
    let mut late = join(&server, "late").await;
    late.session.send(ClientMsg::JoinChannel { channel: room, password: Some("falsch".into()) }).unwrap();
    expect_msg(&mut late.events, |m| matches!(m, ServerMsg::Error { .. })).await;
    late.session.send(ClientMsg::JoinChannel { channel: room, password: Some("geheim".into()) }).unwrap();
    let late_id = late.welcome.your_id;
    expect_msg(&mut late.events, |m| matches!(m, ServerMsg::ClientUpdated(c) if c.id == late_id && c.channel == room)).await;
    admin.session.send(edit(room, None, Some(None))).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.id == room && !c.has_password)).await;
}

#[tokio::test]
async fn nobody_fills_the_channel_file_storage_alone() {
    let server = start_server().await;
    let (mut boss, _) = join_instance_admin(&server).await;
    let quota = VServerQuota { channel_files_bytes: 4000, ..VServerQuota::default() };
    boss.session.send(ClientMsg::UpdateVServer { id: 1, name: None, enabled: None, quota: Some(quota) }).unwrap();
    expect_msg(&mut boss.events, |m| matches!(m, ServerMsg::VServerList { .. })).await;
    let lobby = boss.welcome.default_channel;

    // Whoever creates a temporary channel is its admin and may upload there,
    // but only a quarter of the server's space.
    let temp_channel = |name: &str| ClientMsg::CreateChannel {
        parent: None,
        name: name.into(),
        topic: String::new(),
        password: None,
        codec: Codec::DEFAULT,
        icon: Icon::Default,
        needed_talk_power: 0,
        access: Default::default(),
        lifetime: ChannelLifetime::Temporary,
        style: Default::default(),
    };
    let mut anna = join(&server, "anna").await;
    anna.session.send(temp_channel("Annas")).unwrap();
    let ServerMsg::ChannelCreated(annas) =
        expect_msg(&mut anna.events, |m| matches!(m, ServerMsg::ChannelCreated(_))).await
    else {
        unreachable!()
    };
    let start = |channel, name: &str, size| ClientMsg::StartChannelUpload {
        channel,
        folder: None,
        name: name.into(),
        size,
        sha256: "0".repeat(64),
    };
    let data = [1u8; 600];
    put_file(&mut anna, annas.id, None, "a.bin", &data, sha256_hex(&data)).await;
    expect_msg(&mut anna.events, |m| matches!(m, ServerMsg::ChannelFilesChanged { .. })).await;
    anna.session.send(start(annas.id, "b.bin", 500)).unwrap();
    expect_msg(&mut anna.events, |m| matches!(m, ServerMsg::Error { message, .. } if message.contains("Deine Dateien"))).await;

    // A second identity doesn't help: temporary channels share a quarter.
    let mut bert = join(&server, "bert").await;
    bert.session.send(temp_channel("Berts")).unwrap();
    let ServerMsg::ChannelCreated(berts) =
        expect_msg(&mut bert.events, |m| matches!(m, ServerMsg::ChannelCreated(c) if c.name == "Berts")).await
    else {
        unreachable!()
    };
    bert.session.send(start(berts.id, "c.bin", 500)).unwrap();
    expect_msg(&mut bert.events, |m| matches!(m, ServerMsg::Error { message, .. } if message.contains("temporären"))).await;
    bert.session.send(start(berts.id, "c.bin", 400)).unwrap();
    expect_msg(&mut bert.events, |m| matches!(m, ServerMsg::ChannelUploadReady { .. })).await;

    // Admins aren't limited to a share.
    let big = [2u8; 3000];
    put_file(&mut boss, lobby, None, "big.bin", &big, sha256_hex(&big)).await;
    expect_msg(&mut boss.events, |m| matches!(m, ServerMsg::ChannelFilesChanged { channel } if *channel == lobby)).await;
}

#[tokio::test]
async fn deleted_servers_are_erased_after_a_while() {
    let dir = std::env::temp_dir().join(format!("foxwave-test-{}", hex_id()));
    let _cleanup = TempDir(dir.clone());
    // As left by servers deleted long ago, just now, and by something else.
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
    let old = dir.join("vservers/deleted-7-1000");
    let recent = dir.join(format!("vservers/deleted-8-{now}"));
    let other = dir.join("vservers/deleted-irgendwas");
    // Number 1 is in use (again): its files must stay.
    let restored = dir.join("vservers/deleted-1-1000");
    let config = || Config {
        bind: "127.0.0.1:0".parse().unwrap(),
        data_dir: dir.clone(),
        server_name: "x".into(),
        description: String::new(),
        server_password: None,
        limits: test_limits(),
        reset_settings: false,
        keep_ip_days: None,
        keep_deleted_days: 30,
        channel_files: Default::default(),
    };
    drop(Server::bind(config()).unwrap());
    for d in [&old, &recent, &other, &restored] {
        std::fs::create_dir_all(d).unwrap();
    }
    for id in ["1", "7", "8"] {
        std::fs::create_dir_all(dir.join("channel-files").join(id)).unwrap();
    }
    let server = Server::bind(config()).unwrap();
    tokio::spawn(server.run());
    for _ in 0..50 {
        if !old.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!old.exists() && !dir.join("channel-files/7").exists());
    assert!(recent.exists() && dir.join("channel-files/8").exists());
    assert!(other.exists());
    assert!(restored.exists() && dir.join("channel-files/1").exists());
}

#[tokio::test]
async fn the_default_address_accepts_ipv4_and_ipv6() {
    let dir = std::env::temp_dir().join(format!("foxwave-test-{}", hex_id()));
    let _cleanup = TempDir(dir.clone());
    let server = Server::bind(Config {
        bind: "[::]:0".parse().unwrap(),
        data_dir: dir.clone(),
        server_name: "x".into(),
        description: String::new(),
        server_password: None,
        limits: test_limits(),
        reset_settings: false,
        keep_ip_days: None,
        keep_deleted_days: 30,
        channel_files: Default::default(),
    })
    .unwrap();
    let port = server.local_addr().unwrap().port();
    let fingerprint = server.fingerprint.clone();
    tokio::spawn(server.run());
    for (host, nick) in [("127.0.0.1", "vier"), ("[::1]", "sechs")] {
        connect(&format!("{host}:{port}"), nick, &test_identity(), Some(&fingerprint), None, None)
            .await
            .unwrap_or_else(|e| panic!("{host}: {e:?}"));
    }
}

#[tokio::test]
async fn channel_style_and_description() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let mut guest = join(&server, "gast").await;
    let lobby = admin.welcome.default_channel;
    let restyle = |style| match edit_icon(lobby, Icon::Default) {
        ClientMsg::EditChannel { channel, .. } => ClientMsg::EditChannel {
            channel,
            name: None,
            topic: None,
            password: None,
            codec: None,
            icon: None,
            needed_talk_power: None,
            access: None,
            lifetime: None,
            style: Some(style),
        },
        _ => unreachable!(),
    };
    let style = ChannelStyle { color: Some(0xff8a45), fill: "~=".into(), bold: true, ..Default::default() };
    admin.session.send(restyle(style.clone())).unwrap();
    expect_msg(&mut guest.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.style == style)).await;
    for bad in [
        ChannelStyle { color: Some(0x1_000_000), ..Default::default() },
        ChannelStyle { fill: "\u{202E}".into(), ..Default::default() },
    ] {
        admin.session.send(restyle(bad)).unwrap();
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;
    }

    let describe = |text: &str| ClientMsg::SetChannelDescription { channel: lobby, text: text.into() };
    guest.session.send(describe("von mir")).unwrap();
    expect_msg(&mut guest.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
    admin.session.send(describe(&"x".repeat(MAX_CHANNEL_DESCRIPTION_LEN + 1))).unwrap();
    expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, .. })).await;

    // The longest one allowed, four bytes per character.
    let text = format!("# Regeln\n{}", "🦊".repeat(MAX_CHANNEL_DESCRIPTION_LEN - 9));
    admin.session.send(describe(&text)).unwrap();
    let ServerMsg::ChannelUpdated(info) =
        expect_msg(&mut guest.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.description != 0)).await
    else {
        unreachable!()
    };
    guest.session.send(ClientMsg::GetChannelDescription { channel: lobby }).unwrap();
    expect_msg(&mut guest.events, |m| {
        matches!(m, ServerMsg::ChannelDescription { channel, mark, text: t }
            if *channel == lobby && *mark == info.description && *t == text)
    })
    .await;
    // Only so many channel changes at once.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    admin.session.send(describe("")).unwrap();
    expect_msg(&mut guest.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.description == 0)).await;
}

#[tokio::test]
async fn a_dead_address_does_not_hold_up_the_next() {
    let server = start_server().await;
    // Swallows everything, like IPv6 that is set up but doesn't work.
    let dead = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addrs = [dead.local_addr().unwrap(), server.addr.parse().unwrap()];
    let found = timeout(Duration::from_secs(5), foxwave_client_core::fetch_fingerprint_from(&addrs)).await;
    assert_eq!(found.expect("waits for the dead address").unwrap(), server.fingerprint);
}

/// Clients older than the negotiation minimum are a hard cut and get a refusal
/// that names the server's protocol number. A client from a newer protocol is
/// an append-only superset, so the version gate admits it (capability
/// negotiation then hides what the server doesn't know); it is stopped only by
/// the ordinary checks, never by a version mismatch.
#[tokio::test]
async fn old_clients_are_refused_but_newer_ones_get_in() {
    let s = start_server().await;
    async fn ask(s: &TestServer, version: u32) -> ServerMsg {
        let mut ep = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
        ep.set_default_client_config(accept_pinned(&s.fingerprint));
        let conn = ep.connect(s.addr.parse().unwrap(), SERVER_NAME).unwrap().await.unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let hello = ClientMsg::Hello {
            version,
            nickname: "x".into(),
            public_key: [7; 32],
            pow_counter: 0,
            server_password: None,
            vserver: String::new(),
            invite: None,
            capabilities: Capabilities::ALL,
        };
        write_frame(&mut send, &hello).await.unwrap();
        timeout(Duration::from_secs(5), read_frame::<_, ServerMsg>(&mut recv)).await.unwrap().unwrap()
    }

    // Below the minimum: refused, with the upgrade message clients parse.
    let answer = ask(&s, MIN_PROTOCOL_VERSION - 1).await;
    let ServerMsg::Error { code: ErrorCode::VersionMismatch, message } = answer else {
        panic!("too-old client should get VersionMismatch: {answer:?}");
    };
    assert!(message.starts_with(&format!("Server spricht Protokoll {PROTOCOL_VERSION}, ")), "{message}");
    assert!(message.ends_with("Bitte den Client aktualisieren."), "{message}");

    // From the future: admitted at the version gate. It is stopped next by the
    // security-level check (the forged key can't meet it), not by the version.
    let answer = ask(&s, PROTOCOL_VERSION + 5).await;
    assert!(
        !matches!(answer, ServerMsg::Error { code: ErrorCode::VersionMismatch, .. }),
        "a newer client must pass the version gate, got: {answer:?}"
    );
}

/// The whole point of the capability window, end to end: a client from a future
/// protocol — a higher version, and a message whose variant this server has
/// never seen — is served like anyone else. The server admits it, skips the
/// unknown message instead of dropping the connection, and still answers the
/// messages it does know.
#[tokio::test]
async fn a_future_client_is_served_and_unknown_messages_skipped() {
    use ed25519_dalek::{Signer, SigningKey};
    let s = start_server().await;
    let id = test_identity(); // meets TEST_LEVEL, so the proof-of-work passes
    let key = SigningKey::from_bytes(&id.secret());

    let mut ep = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    ep.set_default_client_config(accept_pinned(&s.fingerprint));
    let conn = ep.connect(s.addr.parse().unwrap(), SERVER_NAME).unwrap().await.unwrap();
    let (mut send, mut recv) = conn.open_bi().await.unwrap();

    // A Hello from a protocol well past ours.
    let hello = ClientMsg::Hello {
        version: PROTOCOL_VERSION + 9,
        nickname: "zukunft".into(),
        public_key: id.public_key(),
        pow_counter: id.counter(),
        server_password: None,
        vserver: String::new(),
        invite: None,
        capabilities: Capabilities::ALL,
    };
    write_frame(&mut send, &hello).await.unwrap();

    // Challenge / Auth, signed with the same identity.
    let ServerMsg::Challenge { nonce } =
        timeout(Duration::from_secs(5), read_frame::<_, ServerMsg>(&mut recv)).await.unwrap().unwrap()
    else {
        panic!("expected a challenge for the future client");
    };
    let mut binding = [0u8; 32];
    conn.export_keying_material(&mut binding, AUTH_EXPORTER_LABEL, b"").unwrap();
    let signature = key.sign(&auth_message(&nonce, &binding)).to_bytes().to_vec();
    write_frame(&mut send, &ClientMsg::Auth { signature }).await.unwrap();

    // Admitted: the newer client gets a Welcome like anyone else.
    let welcome = timeout(Duration::from_secs(5), read_frame::<_, ServerMsg>(&mut recv)).await.unwrap().unwrap();
    assert!(matches!(welcome, ServerMsg::Welcome(_)), "future client should be welcomed, got {welcome:?}");

    // A message from a variant this build doesn't know (index one past its end).
    // The server must skip it, not drop the connection.
    let unknown = [CLIENT_MSG_VARIANTS as u8];
    send.write_all(&(unknown.len() as u32).to_be_bytes()).await.unwrap();
    send.write_all(&unknown).await.unwrap();

    // A message it does know still gets through and is answered.
    write_frame(&mut send, &ClientMsg::Ping { nonce: 777 }).await.unwrap();
    let mut pong = None;
    for _ in 0..12 {
        match timeout(Duration::from_secs(5), read_frame::<_, ServerMsg>(&mut recv)).await.unwrap().unwrap() {
            ServerMsg::Pong { nonce } => {
                pong = Some(nonce);
                break;
            }
            _ => {} // history and other frames may arrive first; look past them
        }
    }
    assert_eq!(pong, Some(777), "server kept serving the known Ping after skipping the unknown message");
}

/// Temporary channels below other people's channels are a right of their own.
#[tokio::test]
async fn temporary_subchannels_need_their_own_right() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let mut user = join(&server, "user").await;
    let lobby = user.welcome.default_channel;
    let below = |name: &str| create_msg(name, Some(lobby), ChannelLifetime::Temporary);

    user.session.send(below("Nein")).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;

    // Allowed in this one channel by naming the group there.
    let access = |groups: Option<Vec<u32>>| ClientMsg::EditChannel {
        channel: lobby,
        name: None,
        topic: None,
        password: None,
        codec: None,
        icon: None,
        needed_talk_power: None,
        access: Some(ChannelAccess { join: None, text: None, subchannels: groups }),
        lifetime: None,
        style: None,
    };
    admin.session.send(access(Some(vec![3]))).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.id == lobby && c.access.subchannels.is_some())).await;
    user.session.send(below("Hier schon")).unwrap();
    created(&mut user, "Hier schon").await;

    // Or everywhere, by the group's right.
    admin.session.send(access(None)).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.id == lobby && c.access.subchannels.is_none())).await;
    let permissions = Permissions::TALK.union(Permissions::SEND_TEXT).union(Permissions::CREATE_TEMPORARY_SUBCHANNEL);
    admin
        .session
        .send(ClientMsg::EditGroup { group: 3, name: None, permissions: Some(permissions), talk_power: None, icon: None })
        .unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::GroupUpdated(g) if g.id == 3 && g.permissions == permissions)).await;
    user.session.send(below("Überall")).unwrap();
    created(&mut user, "Überall").await;
    // That right alone doesn't reach the top level.
    user.session.send(create_msg("Oben", None, ChannelLifetime::Temporary)).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::Error { code: ErrorCode::PermissionDenied, .. })).await;
}

#[tokio::test]
async fn spacers_cannot_be_temporary() {
    let server = start_server().await;
    let mut admin = join_admin(&server, "admin", &test_identity()).await;
    let mut user = join(&server, "user").await;
    let create = |name: &str, lifetime| ClientMsg::CreateChannel {
        parent: None,
        name: name.into(),
        topic: String::new(),
        password: None,
        codec: Codec::DEFAULT,
        icon: Icon::Default,
        needed_talk_power: 0,
        access: ChannelAccess::default(),
        lifetime,
        style: Default::default(),
    };
    let edit = |channel, name: Option<&str>, lifetime| ClientMsg::EditChannel {
        channel,
        name: name.map(Into::into),
        topic: None,
        password: None,
        codec: None,
        icon: None,
        needed_talk_power: None,
        access: None,
        lifetime,
        style: None,
    };
    let refused = |m: &ServerMsg| matches!(m, ServerMsg::Error { code: ErrorCode::InvalidRequest, message } if message.contains("Trenner"));

    user.session.send(create("[cspacer]Meins", ChannelLifetime::Temporary)).unwrap();
    expect_msg(&mut user.events, refused).await;
    // Nor by renaming an own channel afterwards.
    user.session.send(create("Meins", ChannelLifetime::Temporary)).unwrap();
    let ServerMsg::ChannelCreated(own) =
        expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ChannelCreated(c) if c.name == "Meins")).await
    else {
        unreachable!()
    };
    user.session.send(edit(own.id, Some("[cspacer]Meins"), None)).unwrap();
    expect_msg(&mut user.events, refused).await;
    user.session.send(edit(own.id, Some("Deins"), None)).unwrap();
    expect_msg(&mut user.events, |m| matches!(m, ServerMsg::ChannelUpdated(c) if c.name == "Deins")).await;

    // Lasting ones stay possible, but don't become temporary.
    admin.session.send(create("[cspacer]Bau", ChannelLifetime::Permanent)).unwrap();
    let ServerMsg::ChannelCreated(spacer) =
        expect_msg(&mut admin.events, |m| matches!(m, ServerMsg::ChannelCreated(c) if c.name == "[cspacer]Bau")).await
    else {
        unreachable!()
    };
    admin.session.send(edit(spacer.id, None, Some(ChannelLifetime::Temporary))).unwrap();
    expect_msg(&mut admin.events, refused).await;
}
