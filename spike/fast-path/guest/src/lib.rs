//! A plugin as a WebAssembly component: decode the event, answer with one action.
use prost::Message;
wit_bindgen::generate!({ path: "wit", world: "plugin" });

#[derive(Clone, PartialEq, Message)]
struct Event {
    #[prost(uint64, tag = "1")] seq: u64,
    #[prost(fixed64, tag = "2")] t0: u64,
    #[prost(bytes = "vec", tag = "7")] payload: Vec<u8>,
}
struct P;
impl Guest for P {
    fn handle(event: Vec<u8>) -> Vec<u8> {
        if event.len() > 100_000 { return Vec::new(); } // the frame case: only the copy in counts
        Event::decode(&event[..]).unwrap().encode_to_vec()
    }
    fn spin() { loop { std::hint::black_box(0); } }
}
export!(P);
