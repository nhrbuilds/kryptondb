use std::{future::pending, time::Duration};

use bson::{doc, oid::ObjectId, Bson, Document};
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt},
    sync::watch,
};

pub(super) struct AwaitableHello {
    process_id: ObjectId,
    counter: i64,
    delay: Duration,
}

impl AwaitableHello {
    pub(super) fn parse(
        command: &str,
        body: &Document,
        exhaust: bool,
    ) -> Result<Option<Self>, Document> {
        if !matches!(command, "hello" | "isMaster" | "ismaster" | "isMasterShell") {
            return Ok(None);
        }
        let topology = body.get("topologyVersion").filter(|v| **v != Bson::Null);
        let wait = body.get("maxAwaitTimeMS").filter(|v| **v != Bson::Null);
        let (topology, wait) = match (topology, wait) {
            (Some(topology), Some(wait)) => (topology, wait),
            (None, None) if !exhaust => return Ok(None),
            (None, None) => {
                return Err(error(
                    51756,
                    "Location51756",
                    "An isMaster or hello request with exhaust must specify 'maxAwaitTimeMS'",
                ))
            }
            (Some(_), None) => {
                return Err(error(
                    31368,
                    "Location31368",
                    "A request with a 'topologyVersion' must include 'maxAwaitTimeMS'",
                ))
            }
            (None, Some(_)) => {
                return Err(error(
                    31368,
                    "Location31368",
                    "A request with 'maxAwaitTimeMS' must include a 'topologyVersion'",
                ))
            }
        };

        let Bson::Document(topology) = topology else {
            return Err(wrong_type(
                &format!("{command}.topologyVersion"),
                topology,
                "type 'object'",
            ));
        };
        let process_id = match topology.get("processId") {
            Some(Bson::ObjectId(id)) => *id,
            Some(value) => {
                return Err(wrong_type(
                    &format!("{command}.topologyVersion.processId"),
                    value,
                    "type 'objectId'",
                ))
            }
            None => return Err(missing(&format!("{command}.topologyVersion.processId"))),
        };
        let counter = match topology.get("counter") {
            Some(Bson::Int64(counter)) => *counter,
            Some(value) => {
                return Err(wrong_type(
                    &format!("{command}.topologyVersion.counter"),
                    value,
                    "type 'long'",
                ))
            }
            None => return Err(missing(&format!("{command}.topologyVersion.counter"))),
        };
        if let Some(field) = topology
            .keys()
            .find(|key| *key != "processId" && *key != "counter")
        {
            return Err(error(
                40415,
                "IDLUnknownField",
                format!("BSON field '{command}.topologyVersion.{field}' is an unknown field."),
            ));
        }
        let millis = match wait {
            Bson::Int64(millis) => *millis,
            value => kryptondb_core::document::as_f64(value)
                .map(|n| n as i64)
                .ok_or_else(|| {
                    wrong_type(
                        &format!("{command}.maxAwaitTimeMS"),
                        value,
                        "types '[decimal, long, int, double]'",
                    )
                })?,
        };
        if millis < 0 {
            return Err(error(
                2,
                "BadValue",
                format!("BSON field 'maxAwaitTimeMS' value must be >= 0, actual value '{millis}'"),
            ));
        }
        Ok(Some(Self {
            process_id,
            counter,
            // The standalone reference applies a 500 ms minimum to
            // awaitable hello before authentication.
            delay: Duration::from_millis(millis.max(500) as u64),
        }))
    }

    pub(super) fn initial_delay(&self, reply: &Document) -> Result<Duration, Document> {
        let topology = reply
            .get_document("topologyVersion")
            .expect("hello topology");
        let process_id = topology
            .get_object_id("processId")
            .expect("hello process id");
        let counter = topology.get_i64("counter").expect("hello counter");
        if process_id != self.process_id || self.counter < counter {
            return Ok(Duration::ZERO);
        }
        if self.counter > counter {
            return Err(error(51764, "Location51764", format!(
                "Received a topology version with counter: {} which is greater than the server topology version counter: {counter}",
                self.counter,
            )));
        }
        Ok(self.delay)
    }

    pub(super) fn delay(&self) -> Duration {
        self.delay
    }
}

/// The topology of this standalone process is static. Wait for the heartbeat
/// deadline, unless the peer closes the socket or the server shuts down.
pub(super) async fn wait(
    stream: &mut (impl AsyncBufRead + Unpin),
    shutdown: &mut watch::Receiver<bool>,
    delay: Duration,
) -> bool {
    if delay.is_zero() {
        return true;
    }
    tokio::select! {
        _ = shutdown.changed() => false,
        _ = tokio::time::sleep(delay) => true,
        _ = async {
            // Keep buffered requests untouched. Only a closed or failed
            // socket ends the wait early.
            if stream.fill_buf().await.is_ok_and(|bytes| !bytes.is_empty()) {
                pending::<()>().await;
            }
        } => false,
    }
}

fn error(code: i32, name: &str, message: impl Into<String>) -> Document {
    doc! { "ok": 0.0, "code": code, "codeName": name, "errmsg": message.into() }
}

fn missing(field: &str) -> Document {
    error(
        40414,
        "IDLFailedToParse",
        format!("BSON field '{field}' is missing but a required field"),
    )
}

fn wrong_type(field: &str, value: &Bson, expected: &str) -> Document {
    let actual = crate::commands::aggregation::bson_type_name(value);
    error(
        14,
        "TypeMismatch",
        format!("BSON field '{field}' is the wrong type '{actual}', expected {expected}"),
    )
}
