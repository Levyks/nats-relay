//! A stand-in for the backend: a test says what each question is answered with.

use crate::{Client, Relay, Reply, Sink, Transport};
use relay_api::{ApiError, Listen, Op};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::{Poll, Waker};

type Answer = Box<dyn Fn(&str) -> Result<String, ApiError>>;

/// Answers at once. A question without an answer fails with its name.
#[derive(Clone, Default)]
pub struct Fake {
    answers: Rc<RefCell<HashMap<&'static str, Answer>>>,
    asked: Rc<RefCell<Vec<(&'static str, String)>>>,
    sinks: Rc<RefCell<Vec<(Listen, Sink)>>>,
    signs_in: bool,
    held: Arc<Mutex<Held>>,
    signed_out: Rc<Cell<u32>>,
    address: Option<&'static str>,
}

/// Answers that wait until the test lets them through.
#[derive(Default)]
struct Held {
    on: bool,
    waiting: Vec<Waker>,
}

impl Fake {
    pub fn new() -> Self {
        Self::default()
    }

    /// Answers a kind of question from now on.
    pub fn on<O: Op>(self, answer: impl Fn(O) -> Result<O::Out, ApiError> + 'static) -> Self {
        let answer: Answer = Box::new(move |body| {
            let op = serde_json::from_str(body).expect("the question reads back");
            answer(op).map(|out| serde_json::to_string(&out).expect("the answer is JSON"))
        });
        self.answers.borrow_mut().insert(O::NAME, answer);
        self
    }

    /// From now on an answer to a new question is on its way until
    /// [`release`](Self::release).
    pub fn hold(&self) {
        self.held.lock().unwrap().on = true;
    }

    /// Lets what [`hold`](Self::hold) kept back arrive.
    pub fn release(&self) {
        let waiting = {
            let mut held = self.held.lock().unwrap();
            held.on = false;
            std::mem::take(&mut held.waiting)
        };
        for waker in waiting {
            waker.wake();
        }
    }

    /// Stands for the web console, where people sign in.
    pub fn signing_in(mut self) -> Self {
        self.signs_in = true;
        self
    }

    /// Where the pages are said to come from.
    pub fn at(mut self, address: &'static str) -> Self {
        self.address = Some(address);
        self
    }

    /// How often the page for signing in was asked for.
    pub fn signed_out_times(&self) -> u32 {
        self.signed_out.get()
    }

    /// The questions of a kind so far.
    pub fn asked<O: Op>(&self) -> Vec<O> {
        let asked = self.asked.borrow();
        let of_kind = asked.iter().filter(|(name, _)| *name == O::NAME);
        of_kind
            .map(|(_, body)| serde_json::from_str(body).expect("it reads back"))
            .collect()
    }

    /// Sends an event to everybody who listens to `what`, and says to how many.
    pub fn emit(&self, what: &Listen, event: relay_api::LiveEvent) -> usize {
        let sinks = self.sinks.borrow();
        let listeners = sinks.iter().filter(|(w, _)| w == what);
        listeners.filter(|(_, sink)| sink(event.clone())).count()
    }

    pub fn relay(&self) -> Relay {
        Relay::new(Client::new(self.clone()))
    }
}

impl Transport for Fake {
    fn signs_in(&self) -> bool {
        self.signs_in
    }

    fn address(&self) -> String {
        self.address.unwrap_or("http://relay.example:8480").into()
    }

    fn signed_out(&self) {
        self.signed_out.set(self.signed_out.get() + 1);
    }

    fn call(&self, name: &'static str, body: String) -> Reply<String> {
        self.asked.borrow_mut().push((name, body.clone()));
        let answer = match self.answers.borrow().get(name) {
            Some(answer) => answer(&body),
            None => Err(ApiError::Unavailable(format!(
                "the test has no answer to {name}"
            ))),
        };
        let held = self.held.clone();
        if !held.lock().unwrap().on {
            return Box::pin(async move { answer });
        }
        Box::pin(std::future::poll_fn(move |context| {
            let mut held = held.lock().unwrap();
            if held.on {
                held.waiting.push(context.waker().clone());
                Poll::Pending
            } else {
                Poll::Ready(answer.clone())
            }
        }))
    }

    fn listen(&self, what: Listen, sink: Sink) -> Box<dyn std::any::Any> {
        self.sinks.borrow_mut().push((what, sink));
        Box::new(())
    }
}
