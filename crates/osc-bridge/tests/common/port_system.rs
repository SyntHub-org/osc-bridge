//! A fake MIDI system for `Hardware::over`: ports that a program may open once, as WinMM
//! exclusive drivers allow. A second opening of a port is refused and counted, whether or not the
//! first was dropped. A device answers a request sent on an output with replies heard on an
//! input, after a delay.

use osc_bridge::midi_port::{OutputPort, PortId, PortSystem};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

type Listener = Arc<Mutex<Box<dyn FnMut(&[u8]) + Send>>>;

struct Reply {
    output: String,
    request: Vec<u8>,
    input: String,
    replies: Vec<Vec<u8>>,
    delay: Duration,
}

#[derive(Default)]
struct State {
    outputs: Vec<String>,
    inputs: Vec<String>,
    held_by_other: HashMap<String, String>,
    opened_outputs: Vec<PortId>,
    opened_inputs: Vec<PortId>,
    refused: Vec<String>,
    listeners: HashMap<PortId, Listener>,
    replies: Vec<Reply>,
    sent: Vec<(String, Vec<u8>)>,
}

/// The shared handle of a fake MIDI system: one clone goes to `Hardware::over`, the test keeps
/// another to count the openings and to make a device speak.
#[derive(Clone, Default)]
pub struct FakePorts {
    state: Arc<Mutex<State>>,
}

impl FakePorts {
    pub fn new(outputs: &[&str], inputs: &[&str]) -> Self {
        let ports = Self::default();
        {
            let mut s = ports.state.lock().unwrap();
            s.outputs = outputs.iter().map(|n| n.to_string()).collect();
            s.inputs = inputs.iter().map(|n| n.to_string()).collect();
        }
        ports
    }

    /// The box `Hardware::over` takes.
    pub fn system(&self) -> Box<dyn PortSystem> {
        Box::new(self.clone())
    }

    /// A port another program holds: opening it fails with `cause`.
    pub fn held_by_other(self, port: &str, cause: &str) -> Self {
        self.state.lock().unwrap().held_by_other.insert(port.to_string(), cause.to_string());
        self
    }

    /// When `request` is sent on `output`, `input` hears `replies` in order, `delay` later.
    pub fn answering(self, output: &str, request: &[u8], input: &str, replies: Vec<Vec<u8>>, delay: Duration) -> Self {
        self.state.lock().unwrap().replies.push(Reply {
            output: output.to_string(),
            request: request.to_vec(),
            input: input.to_string(),
            replies,
            delay,
        });
        self
    }

    /// A message `input` hears now, if it is open.
    pub fn say(&self, input: &str, message: &[u8]) {
        let id = PortId { name: input.to_string(), rank: 0 };
        let listener = self.state.lock().unwrap().listeners.get(&id).cloned();
        if let Some(l) = listener {
            (l.lock().unwrap())(message);
        }
    }

    /// How many times each output and each input was opened with success, by direction and port name ("output X", "input X").
    pub fn opened(&self) -> HashMap<String, usize> {
        let s = self.state.lock().unwrap();
        let mut count = HashMap::new();
        for id in &s.opened_outputs {
            *count.entry(format!("output {id}")).or_insert(0) += 1;
        }
        for id in &s.opened_inputs {
            *count.entry(format!("input {id}")).or_insert(0) += 1;
        }
        count
    }

    /// The openings the system refused because the port was already opened once.
    pub fn refused_second_openings(&self) -> Vec<String> {
        self.state.lock().unwrap().refused.clone()
    }

    /// What was sent on the outputs, in order.
    pub fn sent(&self) -> Vec<(String, Vec<u8>)> {
        self.state.lock().unwrap().sent.clone()
    }
}

struct FakeOutput {
    name: String,
    state: Arc<Mutex<State>>,
}

impl OutputPort for FakeOutput {
    fn send(&mut self, message: &[u8]) -> Result<(), String> {
        let due: Vec<(Listener, Vec<Vec<u8>>, Duration)> = {
            let mut s = self.state.lock().unwrap();
            s.sent.push((self.name.clone(), message.to_vec()));
            s.replies
                .iter()
                .filter(|r| r.output == self.name && r.request == message)
                .filter_map(|r| {
                    let id = PortId { name: r.input.clone(), rank: 0 };
                    s.listeners.get(&id).map(|l| (l.clone(), r.replies.clone(), r.delay))
                })
                .collect()
        };
        for (listener, replies, delay) in due {
            std::thread::spawn(move || {
                std::thread::sleep(delay);
                for r in replies {
                    (listener.lock().unwrap())(&r);
                }
            });
        }
        Ok(())
    }
}

impl PortSystem for FakePorts {
    fn outputs(&self) -> Vec<String> {
        self.state.lock().unwrap().outputs.clone()
    }

    fn inputs(&self) -> Vec<String> {
        self.state.lock().unwrap().inputs.clone()
    }

    fn open_output(&self, port: &PortId) -> Result<Box<dyn OutputPort>, String> {
        let mut s = self.state.lock().unwrap();
        if let Some(cause) = s.held_by_other.get(&port.name) {
            return Err(cause.clone());
        }
        if s.opened_outputs.contains(port) {
            s.refused.push(format!("output {port}"));
            return Err("MMSYSERR_ALLOCATED".to_string());
        }
        s.opened_outputs.push(port.clone());
        Ok(Box::new(FakeOutput { name: port.name.clone(), state: self.state.clone() }))
    }

    fn open_input(&self, port: &PortId, on_message: Box<dyn FnMut(&[u8]) + Send>) -> Result<Box<dyn Send>, String> {
        let mut s = self.state.lock().unwrap();
        if let Some(cause) = s.held_by_other.get(&port.name) {
            return Err(cause.clone());
        }
        if s.opened_inputs.contains(port) {
            s.refused.push(format!("input {port}"));
            return Err("MMSYSERR_ALLOCATED".to_string());
        }
        s.opened_inputs.push(port.clone());
        s.listeners.insert(port.clone(), Arc::new(Mutex::new(on_message)));
        Ok(Box::new(()))
    }
}
