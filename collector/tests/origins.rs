//! Which app a hook came from reaches the shell before the alert does, and goes nowhere else.
use std::{io::{Read,Write},net::TcpStream,path::PathBuf,sync::{Arc,Mutex},time::Duration};
use collector::{CollectorInput,EventBus,FakeClock,NormalizedMapper,Origin,OriginSink,Receiver,ReceiverCredentials};
use serde_json::json;
const BASE:u64=1791806400000;
const AGENT:&str="00000000000000000000000000000001";

fn scratch(name:&str)->PathBuf {
    let p=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("test-output").join(format!("{}-{name}",std::process::id()));
    std::fs::create_dir_all(&p).unwrap(); p
}
fn body()->Vec<u8> {
    serde_json::to_vec(&json!({"v":1,"agent":"claude","instance":AGENT,"parent":null,"root_id":"00000000000000000000000000000003",
        "account_id":null,"session_id":null,"turn_id":null,"request_id":null,"host":"cli","kind":"needs_permission","source":"hook","confidence":"exact","t":BASE})).unwrap()
}
fn post(server:&Receiver,token:&str,extra:&str,body:&[u8])->u16 {
    let i=server.runtime();
    let mut s=TcpStream::connect(("127.0.0.1",i.port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    write!(s,"POST /e/{} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Busyholm-Token: {token}\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",i.secret,i.port,body.len()).unwrap();
    s.write_all(body).unwrap();
    let mut buf=[0u8;256]; let n=s.read(&mut buf).unwrap();
    std::str::from_utf8(&buf[..n]).unwrap().split_whitespace().nth(1).unwrap().parse().unwrap()
}
fn start(name:&str,bus:&EventBus,sink:OriginSink)->Receiver {
    let keys=ReceiverCredentials{secret:"a".repeat(64),token:"b".repeat(64)};
    Receiver::start_with_origins(&scratch(name).join("runtime.json"),keys,Arc::new(NormalizedMapper{clock:Arc::new(FakeClock::new(BASE))}),bus.sender(),Some(sink)).unwrap()
}

#[test]
fn an_accepted_hook_tells_where_its_agent_runs_before_the_alert_is_queued() {
    let bus=Arc::new(EventBus::bounded(16));
    let seen:Arc<Mutex<Vec<(Vec<String>,Origin,bool)>>>=Arc::default();
    let (log,queue)=(seen.clone(),bus.clone());
    let server=start("origins",&bus,Arc::new(move|agents,o|{
        let first=queue.receiver.try_recv().is_err();
        log.lock().unwrap().push((agents.iter().map(|a|a.to_string()).collect(),o.clone(),first));
    }));
    let token="b".repeat(64);
    let from="X-Busyholm-Parent: 4242\r\nX-Busyholm-App: com.apple.Terminal\r\n";
    assert_eq!(post(&server,&token,from,&body()),204);
    assert_eq!(*seen.lock().unwrap(),[(vec![AGENT.to_string()],Origin{parent:Some(4242),app:Some("com.apple.Terminal".into())},true)]);
    let Ok(CollectorInput::Event(event))=bus.receiver.recv_timeout(Duration::from_secs(1)) else {panic!("the alert itself")};
    let text=serde_json::to_string(&event).unwrap();
    assert!(!text.contains("Terminal")&&!text.contains("4242"),"{text}");
    // An older helper sends neither header, and a value that is no process or bundle identifier is not passed on.
    assert_eq!(post(&server,&token,"",&body()),204);
    assert_eq!(post(&server,&token,"X-Busyholm-Parent: 1\r\nX-Busyholm-App: /Users/someone/project\r\n",&body()),204);
    // Refused: a wrong token, and a body no adapter takes.
    assert_eq!(post(&server,&"c".repeat(64),from,&body()),403);
    assert_eq!(post(&server,&token,from,b"{}"),400);
    assert_eq!(seen.lock().unwrap().len(),1);
}

#[test]
fn a_failing_listener_does_not_cost_the_alert() {
    let bus=EventBus::bounded(16);
    let server=start("origins-panic",&bus,Arc::new(|_,_|panic!("no app found")));
    for _ in 0..3 {
        assert_eq!(post(&server,&"b".repeat(64),"X-Busyholm-Parent: 4242\r\n",&body()),204);
        assert!(matches!(bus.receiver.recv_timeout(Duration::from_secs(1)),Ok(CollectorInput::Event(_))));
    }
}
