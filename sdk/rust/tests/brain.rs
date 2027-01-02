//! A brain's side against a core that the test plays by hand, inside one program.

use std::error::Error;

use adam_contract::core::v1beta1::ActionContent;
use adam_contract::plugin::v1beta1::{
    ActionRefused, BrainStart, Refusal as WireRefusal, StatePart, StateRecord, Welcome,
    core_to_plugin, plugin_to_core, state_write,
};
use adam_sdk::brain::{Brain, Refusal, Request, Told};
use adam_sdk::connection::Program;
use adam_sdk::end::Started;
use adam_sdk::link::{CoreEnd, Link};
use prost::Message;

type Failed = Box<dyn Error>;

async fn hear(core: &mut CoreEnd) -> Result<plugin_to_core::Message, Failed> {
    Ok(core.hear().await?.ok_or("the part ended")?)
}

async fn open() -> Result<(CoreEnd, Brain), Failed> {
    let (link, mut core) = Link::in_program();
    let program = Program {
        name: "example".to_owned(),
        version: "0".to_owned(),
        kinds: Vec::new(),
    };
    let welcome = async {
        hear(&mut core).await?;
        core.say(core_to_plugin::Message::Welcome(Welcome {
            run_id: "run".to_owned(),
            now_ns: 1000,
            ping_every_ms: 2000,
            lost_after_ms: 60_000,
            features: Vec::new(),
        }))
        .await?;
        Ok::<_, Failed>(())
    };
    let (welcome, brain) = tokio::join!(welcome, Brain::open(link, program));
    welcome?;
    Ok((core, brain?))
}

#[tokio::test]
async fn a_state_of_any_size_is_written_and_read_whole() -> Result<(), Failed> {
    let (mut core, mut brain) = open().await?;
    let state = vec![3; (8 << 20) + 1];

    core.say(core_to_plugin::Message::BrainStart(BrainStart {
        key_prefix: "p-".to_owned(),
        next_record: 2,
    }))
    .await?;
    for (data, last) in [(&state[..5], false), (&state[5..], true)] {
        let part = Some(StatePart {
            data: data.to_vec().into(),
            last,
        });
        let record = StateRecord { number: 1, part };
        core.say(core_to_plugin::Message::StateRecord(record))
            .await?;
    }
    assert!(matches!(
        brain.next().await?,
        Told::Start { next_record: 2, .. }
    ));
    let Told::Record { number: 1, data } = brain.next().await? else {
        return Err("no record".into());
    };
    assert_eq!(data, state);

    brain.write_record(2, &state, &[7], &[]).await?;
    let mut written = Vec::new();
    loop {
        let plugin_to_core::Message::StateWrite(write) = hear(&mut core).await? else {
            return Err("no write".into());
        };
        assert_eq!(write.what, Some(state_write::What::Record(2)));
        let part = write.part.ok_or("no part")?;
        written.extend_from_slice(&part.data);
        assert_eq!(write.held_inputs.is_empty(), !part.last);
        if part.last {
            break;
        }
    }
    assert_eq!(written, state);
    Ok(())
}

#[tokio::test]
async fn a_refused_action_never_started() -> Result<(), Failed> {
    let (mut core, mut brain) = open().await?;
    brain
        .send(Request {
            key: "p-1-0-0".parse()?,
            device_number: 5,
            device: "desk.shell".to_owned(),
            epoch: 1,
            valid_for_ms: 1000,
            action: "start".to_owned(),
            arguments: Default::default(),
            observation: 0,
        })
        .await?;
    let plugin_to_core::Message::SendAction(sent) = hear(&mut core).await? else {
        return Err("no action".into());
    };
    assert_eq!(sent.run_id, "run");
    let content = ActionContent::decode(sent.content)?;
    assert_eq!(content.device, "desk.shell");

    core.say(core_to_plugin::Message::ActionRefused(ActionRefused {
        repeat_key: sent.repeat_key,
        refusal: WireRefusal::Halted.into(),
        reason: "halted".to_owned(),
    }))
    .await?;
    let Told::Action { news, .. } = brain.next().await? else {
        return Err("no news".into());
    };
    assert!(news.started().is_some_and(Started::may_send_again));
    assert!(matches!(
        news,
        adam_sdk::brain::News::Refused {
            refusal: Refusal::Halted,
            ..
        }
    ));
    Ok(())
}
