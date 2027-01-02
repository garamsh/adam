//! A host of v0.1.0 says something, takes it back, and reads what came of it, with the client that v0.1.0 made.
//! Only the spec it hands over is written as the new core takes one.

// Says to clippy that the helpers here are test code too.
#![cfg(test)]

use std::thread;
use std::time::Duration;

use adam_contract::body::v1beta1::{
    BodyHalted, Event, InputTaken, LateAnswer, NotStarted, Plugin, Said, Spec, event, input,
    late_answer,
};
use adam_contract::text::v1beta2 as text;
use adam_contract_v010::body::v1beta1::body_service_client::BodyServiceClient;
use adam_contract_v010::body::v1beta1::{
    CancelRequest, ConfigureRequest, GetStatusRequest, ReadEventsRequest, SayRequest, event::Data,
    read_events_response::Message as Read,
};
use adam_contract_v010::plugin::v1beta1::input::What;
use adam_contract_v010::plugin::v1beta1::late_answer::Answer;
use adam_contract_v010::text::v1beta1::Heard;
use adam_core_linux::body::{self, serve};
use adam_core_linux::way::Run;
use prost::Message as _;

#[tokio::test]
async fn the_client_of_v0_1_0_talks_to_the_core() {
    let folder = tempfile::tempdir().unwrap();
    let run = Run::open(folder.path(), body::kinds).unwrap();
    let (remote, id) = (run.remote(), run.id());
    let run = thread::spawn(move || run.run(|_| {}).unwrap());
    let socket = folder.path().join("body.sock");
    let (at, to) = (socket.clone(), remote.clone());
    let server = tokio::spawn(async move { serve(&at, to, id).await.unwrap() });
    let address = format!("unix:{}", socket.display());
    let mut client = loop {
        if let Ok(client) = BodyServiceClient::connect(address.clone()).await {
            break client;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };

    let brain = Plugin {
        name: "llm".to_owned(),
        key: "model".to_owned(),
        remembers: true,
        ..Plugin::default()
    };
    let spec = Spec {
        name: "demo".to_owned(),
        plugins: vec![brain],
        ..Spec::default()
    };
    let configure = ConfigureRequest {
        spec: spec.encode_to_vec().into(),
        replaces: 0,
    };
    client.configure(configure).await.unwrap();
    let say = SayRequest {
        key: "hello".to_owned(),
        brain: String::new(),
        source: "person".to_owned(),
        heard: Some(Heard {
            text: "hello".to_owned(),
            ..Heard::default()
        }),
    };
    let said = client.say(say).await.unwrap().into_inner().input;
    let cancel = CancelRequest {
        key: "stop".to_owned(),
        ..CancelRequest::default()
    };
    let cancelled = client.cancel(cancel).await.unwrap().into_inner().input;

    let request = ReadEventsRequest {
        after: 0,
        types: vec!["input".to_owned()],
    };
    let mut events = client.read_events(request).await.unwrap().into_inner();
    for number in [said, cancelled] {
        let next = tokio::time::timeout(Duration::from_secs(20), events.message());
        let next = next.await.unwrap().unwrap().unwrap().message.unwrap();
        let Read::Event(event) = next else {
            panic!("{next:?}");
        };
        let Some(Data::Input(taken)) = event.data else {
            panic!("{:?}", event.data);
        };
        assert_eq!(taken.brain, "llm");
        let input = taken.input.unwrap();
        assert_eq!(input.number, number);
        match input.what {
            Some(What::Said(given)) => {
                let text = given.heard.unwrap().text;
                assert_eq!(
                    (number, given.source.as_str(), text.as_str()),
                    (said, "person", "hello")
                );
            }
            Some(What::Cancel(_)) => assert_eq!(number, cancelled),
            other => panic!("{other:?}"),
        }
    }
    let status = client.get_status(GetStatusRequest {}).await.unwrap();
    let status = status.into_inner().status.unwrap();
    assert_eq!((status.revision, status.idle), (1, false));
    // Nothing of the part has come.
    let plugins = status.plugins.iter();
    let plugins: Vec<_> = plugins
        .map(|one| (one.plugin.as_str(), one.running, one.starts))
        .collect();
    assert_eq!(plugins, [("llm", false, 0)]);
    assert!(status.units.is_empty(), "{:?}", status.units);

    drop(events);
    server.abort();
    let _ = server.await;
    remote.end();
    run.join().unwrap();
}

/// What the events hold of the messages that moved into the Body contract, and what is said in them.
#[test]
fn the_client_of_v0_1_0_reads_the_moved_messages() {
    let read = |data: event::Data| {
        let event = Event {
            data: Some(data),
            ..Event::default()
        };
        let old = adam_contract_v010::body::v1beta1::Event::decode(&*event.encode_to_vec());
        old.unwrap().data.unwrap()
    };
    let taken = |what: input::What| {
        let data = event::Data::Input(InputTaken {
            brain: "llm".to_owned(),
            input: Some(adam_contract::body::v1beta1::Input {
                number: 7,
                at_ns: 8,
                what: Some(what),
            }),
        });
        let Data::Input(old) = read(data) else {
            panic!("not an input");
        };
        let input = old.input.unwrap();
        assert_eq!((input.number, input.at_ns), (7, 8));
        input.what.unwrap()
    };

    let What::Halted(halted) = taken(input::What::Halted(BodyHalted {
        by: "host".to_owned(),
        reason: "stop".to_owned(),
    })) else {
        panic!("not a halt");
    };
    assert_eq!(
        (halted.by.as_str(), halted.reason.as_str()),
        ("host", "stop")
    );

    let What::LateAnswer(late) = taken(input::What::LateAnswer(LateAnswer {
        repeat_key: "k".to_owned(),
        answer: Some(late_answer::Answer::NotStarted(NotStarted {})),
    })) else {
        panic!("not a late answer");
    };
    assert_eq!(late.repeat_key, "k");
    assert!(matches!(late.answer, Some(Answer::NotStarted(_))));

    let data = event::Data::Said(Said {
        brain: "llm".to_owned(),
        repeat_key: "k".to_owned(),
        say: Some(text::Say {
            text: "done".to_owned(),
            purpose: text::Purpose::Report.into(),
            answers: vec![7],
            cause: text::Cause::UsageLimit.into(),
        }),
    });
    let Data::Said(old) = read(data) else {
        panic!("not said");
    };
    let say = old.say.unwrap();
    assert_eq!(
        (say.text.as_str(), say.purpose, say.answers, say.cause),
        ("done", 2, vec![7], 3)
    );
}
