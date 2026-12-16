use super::*;
use crate::store::Code;
use fleet_common::{files, http::hyper::http::HeaderValue};
use serde_json::{Value, json};
use std::path::PathBuf;

/// A server with user alice (invited, code "c-1", one of two PCs).
struct Fixture {
    server: Server,
    node_key: SigningKey,
    dir: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const HERE: Peer = Peer { ip: IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 7)), binding: [7; 32] };

fn elsewhere() -> Peer {
    Peer { ip: "198.51.100.1".parse().unwrap(), ..HERE }
}

fn code(text: &str, seconds: i64) -> Code {
    Code { hash: sha256(text.as_bytes()), expires: unix_now() + seconds }
}

fn fixture() -> Fixture {
    let dir = files::temp_dir(&std::env::temp_dir(), "fleet-test-").unwrap();
    let node_key = SigningKey::generate();
    let node = |machine: &str| Node {
        machine: machine.into(),
        address: "192.0.2.10:8443".into(),
        mac: Some("02:00:00:00:00:01".into()),
        broadcast: Some("127.0.0.1:9".into()),
        quiet: None,
        report_key: node_key.public(),
    };
    let store = Store::open(&dir);
    let alice = User {
        codes: vec![code("c-1", 100)],
        max_devices: 2,
        can_wake: true,
        nodes: Some(vec!["gaming-pc".into()]),
        ..Default::default()
    };
    store
        .update(|s| {
            s.users.insert("alice".into(), alice);
            s.nodes.insert("gaming-pc".into(), node("gaming-pc"));
            s.nodes.insert("other-pc".into(), node("other-pc"));
            Ok(())
        })
        .unwrap();
    let login = |ip: IpAddr| (ip == HERE.ip).then(|| "alice@example.com".into());
    Fixture { server: Server::new(store, SigningKey::generate(), login), node_key, dir }
}

impl Fixture {
    fn raw(&self, from: Peer, header: (&'static str, &str), path: &str, body: &str) -> (u16, Value) {
        let headers = HeaderMap::from_iter([(header.0.parse().unwrap(), HeaderValue::from_str(header.1).unwrap())]);
        let method = if ["/v1/nodes", "/v1/computers"].contains(&path) { "GET" } else { "POST" };
        let reply = self.server.answer(method, path, Call { headers: &headers, body: body.as_bytes(), from });
        let status = reply.status().as_u16();
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let body = runtime.block_on(http::read(reply.into_body(), 1 << 20)).unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    fn call_from(&self, from: Peer, device: &SigningKey, path: &str, body: Value) -> (u16, Value) {
        self.raw(from, (api::PROOF, &device.prove(&HERE.binding)), path, &body.to_string())
    }

    fn call(&self, path: &str, device: &SigningKey, body: Value) -> (u16, Value) {
        self.call_from(HERE, device, path, body)
    }

    fn join(&self, device: &SigningKey, code: &str) -> u16 {
        self.call("/v1/join", device, json!({"code": code, "device_name": "laptop"})).0
    }

    fn joined(&self) -> SigningKey {
        let device = SigningKey::generate();
        assert_eq!(self.join(&device, "c-1"), 200);
        device
    }

    fn new_code(&self, device: &SigningKey) -> String {
        let (status, reply) = self.call("/v1/code", device, Value::Null);
        assert_eq!(status, 200, "{reply}");
        reply["code"].as_str().unwrap().into()
    }

    fn change(&self, f: impl FnOnce(&mut State)) {
        let change = |s: &mut State| {
            f(s);
            Ok(())
        };
        self.server.store.update(change).unwrap();
    }

    fn change_alice(&self, f: impl FnOnce(&mut User)) {
        self.change(|s| f(s.users.get_mut("alice").unwrap()));
    }
}

#[test]
fn a_code_lets_one_computer_in_and_that_one_can_add_others() {
    let f = fixture();
    let (a, b, c) = (SigningKey::generate(), SigningKey::generate(), SigningKey::generate());
    assert_eq!(f.join(&a, "c-1"), 200);
    assert_eq!(f.join(&a, "c-1"), 200, "the same computer, whose first answer got lost");
    assert_eq!(f.join(&b, "c-1"), 401, "the invite is used up");

    let code = f.new_code(&a);
    assert_eq!((f.join(&b, &code), f.join(&c, &code)), (200, 401));
    assert_eq!(f.call("/v1/code", &a, Value::Null).0, 403, "more computers than allowed");
    let (_, computers) = f.call("/v1/computers", &b, Value::Null);
    assert_eq!((&computers[0]["this"], &computers[1]["this"]), (&json!(false), &json!(true)));

    // A lost computer is removed by the user, with any code it has made.
    f.change_alice(|a| a.max_devices = 3);
    let made_by_the_thief = f.new_code(&a);
    assert_eq!(f.call("/v1/remove", &b, json!({"id": a.public().id()})).0, 200);
    assert_eq!(f.call("/v1/token", &a, Value::Null).0, 401);
    assert_eq!(f.join(&c, &made_by_the_thief), 401);
    assert_eq!(f.call("/v1/token", &b, Value::Null).0, 200);
    assert!(f.server.store.view().unwrap().revoked.contains_key("alice"), "tokens it has end too");
}

#[test]
fn codes_run_out() {
    let f = fixture();
    let device = f.joined();
    f.change_alice(|a| a.max_devices = 9);
    for _ in 0..MOST_CODES {
        f.new_code(&device);
    }
    assert_eq!(f.call("/v1/code", &device, Value::Null).0, 429);
    f.change_alice(|a| a.codes = vec![code("old", -1)]);
    assert_eq!(f.join(&SigningKey::generate(), "old"), 403);
    f.new_code(&device);
    assert_eq!(f.server.store.view().unwrap().users["alice"].codes.len(), 1, "old ones are forgotten");
}

/// Two computers with the same code at the same moment.
#[test]
fn a_code_cannot_be_used_twice_at_once() {
    let f = fixture();
    let results: Vec<u16> = std::thread::scope(|s| {
        let tries: Vec<_> = (0..8).map(|_| s.spawn(|| f.join(&SigningKey::generate(), "c-1"))).collect();
        tries.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(results.iter().filter(|r| **r == 200).count(), 1, "{results:?}");
}

#[test]
fn strangers_learn_nothing() {
    let f = fixture();
    f.joined();
    let device = SigningKey::generate();
    let nothing = (401, json!({"error": "not accepted"}));
    assert_eq!(f.call("/v1/join", &device, json!({"code": "c-2", "device_name": ""})), nothing);
    for path in ["/v1/token", "/v1/nodes", "/v1/wake", "/v1/code", "/v1/computers", "/v1/remove", "/v1/anything", "/"] {
        assert_eq!(f.call(path, &device, json!({"node": "gaming-pc"})), nothing, "{path}");
        assert_eq!(f.raw(HERE, ("x", ""), path, ""), nothing, "{path}");
    }
    let report = json!({"node": "gaming-pc", "status": status()}).to_string();
    assert_eq!(f.raw(HERE, ("x", ""), "/v1/report", &report), nothing);
}

#[test]
fn a_proof_works_only_on_its_own_connection() {
    let f = fixture();
    let device = f.joined();
    let other_connection = Peer { binding: [8; 32], ..HERE };
    assert_eq!(f.call_from(other_connection, &device, "/v1/token", Value::Null).0, 401);
    assert_eq!(f.call_from(elsewhere(), &device, "/v1/token", Value::Null).0, 200, "the address does not matter");
}

#[test]
fn guessing_is_slowed_down_without_locking_anyone_out() {
    let f = fixture();
    let device = f.joined();
    let guesser = SigningKey::generate();
    let tries: Vec<u16> = (0..10).map(|_| f.join(&guesser, "guess")).collect();
    assert!(tries.starts_with(&[401]) && tries.ends_with(&[429]), "{tries:?}");
    let body = json!({"code": "guess", "device_name": ""});
    assert_eq!(f.call_from(elsewhere(), &guesser, "/v1/join", body).0, 401, "others can still join");
    assert_eq!(f.call("/v1/token", &device, Value::Null).0, 200);
}

#[test]
fn a_disabled_account_is_refused() {
    let f = fixture();
    let device = f.joined();
    f.change_alice(|a| (a.disabled, a.codes) = (true, vec![code("c-2", 100)]));
    assert_eq!(f.call("/v1/token", &device, Value::Null).0, 401);
    assert_eq!(f.join(&SigningKey::generate(), "c-2"), 401);
}

#[test]
fn a_tailscale_account_can_be_required_too() {
    let f = fixture();
    let device = f.joined();
    f.change_alice(|a| a.ts_logins = vec!["alice@example.com".into()]);
    assert_eq!(f.call("/v1/token", &device, Value::Null).0, 200);
    assert_eq!(f.call_from(elsewhere(), &device, "/v1/token", Value::Null).0, 403);
    let code = f.new_code(&device);
    let body = json!({"code": code, "device_name": ""});
    let other = SigningKey::generate();
    assert_eq!(f.call_from(elsewhere(), &other, "/v1/join", body.clone()).0, 403);
    assert_eq!(f.call("/v1/join", &other, body).0, 200, "a refusal does not use up the code");
}

#[test]
fn tokens_name_the_device_and_only_the_users_pcs() {
    let f = fixture();
    let device = f.joined();
    let (_, access) = f.call("/v1/token", &device, Value::Null);
    let claims: Claims = f.server.token_key.public().open_token(access["token"].as_str().unwrap()).unwrap();
    assert_eq!((claims.user.as_str(), &claims.nodes), ("alice", &vec!["gaming-pc".to_string()]));
    assert_eq!((claims.device, claims.expires - claims.issued), (device.public().id(), ACCESS_TTL));

    // Removing the only PC someone may use must not give them all the others.
    f.change(|s| drop(s.nodes.remove("gaming-pc")));
    assert_eq!(f.call("/v1/nodes", &device, Value::Null), (200, json!([])));
    f.change_alice(|a| a.nodes = None);
    assert_eq!(f.call("/v1/nodes", &device, Value::Null).1[0]["name"], "other-pc");
}

fn status() -> Value {
    json!({"engine": "ready", "models": [{"name": "qwen4"}], "context": 4096, "busy_owner": false, "person": false, "gpus": []})
}

#[test]
fn reports_are_signed_for_one_connection_and_bring_back_revocations() {
    let f = fixture();
    let device = f.joined();
    f.change(|s| {
        s.revoke("bob");
        s.users.insert("carol".into(), User { disabled: true, ..Default::default() });
    });
    let body = json!({"node": "gaming-pc", "status": status()}).to_string();
    let send = |from: Peer, key: &SigningKey| {
        let sig = key.sign(Use::Report, &[&HERE.binding[..], body.as_bytes()].concat());
        f.raw(from, (api::REPORT_SIGNATURE, &sig), "/v1/report", &body)
    };
    assert_eq!(send(HERE, &SigningKey::generate()).0, 401);
    assert_eq!(send(Peer { binding: [8; 32], ..HERE }, &f.node_key).0, 401, "replayed");
    assert_eq!(f.call("/v1/nodes", &device, Value::Null).1[0]["status"], Value::Null);
    let (code, reply) = send(HERE, &f.node_key);
    assert_eq!((code, &reply["revoked"]["carol"]), (200, &json!(i64::MAX)));
    assert!(reply["revoked"]["bob"].as_i64().unwrap() > 0);
    assert_eq!(f.call("/v1/nodes", &device, Value::Null).1[0]["status"]["engine"], "ready");
}

#[test]
fn waking() {
    let f = fixture();
    let device = f.joined();
    let wake = |node: &str| f.call("/v1/wake", &device, json!({"node": node}));
    assert_eq!(wake("other-pc").0, 404, "not one of theirs");
    f.change(|s| s.nodes.get_mut("gaming-pc").unwrap().quiet = Some("00:00-23:59".into()));
    assert!([409, 200].contains(&wake("gaming-pc").0)); // 200 in the last minute of the day
    f.change(|s| s.nodes.get_mut("gaming-pc").unwrap().quiet = None);
    assert_eq!(wake("gaming-pc").0, 200);
    assert_eq!(f.call("/v1/nodes", &device, Value::Null).1[0]["waking"], true);
    f.change_alice(|a| a.can_wake = false);
    assert_eq!(wake("gaming-pc").0, 403);
}

#[test]
fn quiet_hours() {
    let quiet = |spec, h: u32, m: u32| {
        let (start, end) = parse_quiet(spec).unwrap();
        is_between(start, end, h * 60 + m)
    };
    assert!(quiet("23:00-07:00", 2, 0) && quiet("23:00-07:00", 23, 0) && !quiet("23:00-07:00", 7, 0));
    assert!(quiet("09:00-17:00", 10, 0) && !quiet("09:00-17:00", 8, 59));
    assert!(parse_quiet("9-5").is_none() && parse_quiet("25:00-07:00").is_none());
}
