//! One web setup session. The API authorizes the owner and keeps the opaque
//! session ID. Only an index and the TV's six digits travel down this pipe.
use super::{Result, execute, state, state::Platform};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sidelight_utils::apple_tv::server::{Package, web};
use std::os::fd::AsFd;
use std::path::Path;
use std::time::Duration;
use tokio::io::{
    AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader,
};
use tokio::net::unix::pipe::{Receiver, Sender};
use tokio::sync::oneshot;
use tokio::time::{Instant, timeout, timeout_at};

const LIFE: Duration = Duration::from_secs(180);
// Leave time for the API to read the answer and finish the helper within 45 seconds.
const STEP: Duration = Duration::from_secs(42);
const LINE: u64 = 512;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Ask {
    Select { id: String },
    Code { code: String },
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Why {
    NoDevices,
    DiscoveryFailed,
    PairingFailed,
    InvalidRequest,
    EnrollmentInvalid,
    Busy,
    Expired,
    InternalError,
    TimeLimit,
}

type Run<T> = std::result::Result<T, Why>;

trait Tv {
    fn name(&self) -> &str;
    async fn verify(&self, pin: impl Future<Output = String>) -> Run<Vec<u8>>;
}

impl Tv for web::Choice {
    fn name(&self) -> &str {
        self.name()
    }

    async fn verify(&self, pin: impl Future<Output = String>) -> Run<Vec<u8>> {
        self.pair(pin).await.map_err(|_| Why::PairingFailed)
    }
}

async fn say(output: &mut (impl AsyncWrite + Unpin), line: Value) -> Run<()> {
    let mut bytes = serde_json::to_vec(&line).map_err(|_| Why::InternalError)?;
    bytes.push(b'\n');
    timeout(Duration::from_secs(1), async {
        output.write_all(&bytes).await?;
        output.flush().await
    })
    .await
    .map_err(|_| Why::TimeLimit)?
    .map_err(|_| Why::Expired)
}

async fn ask(input: &mut (impl AsyncBufRead + Unpin)) -> Run<Ask> {
    let mut line = Vec::new();
    input
        .take(LINE + 1)
        .read_until(b'\n', &mut line)
        .await
        .map_err(|_| Why::Expired)?;
    if line.is_empty() {
        return Err(Why::Expired);
    }
    if line.len() as u64 > LINE || !line.ends_with(b"\n") {
        return Err(Why::InvalidRequest);
    }
    // Never surface a decoder error, which can contain the submitted code.
    serde_json::from_slice(&line).map_err(|_| Why::InvalidRequest)
}

/// While the TV is answering there is no valid client command. Closing stdin
/// cancels the outstanding future, even after the code has been submitted.
async fn step<T>(
    input: &mut (impl AsyncBufRead + Unpin),
    work: impl Future<Output = Run<T>>,
) -> Run<T> {
    tokio::select! {
        biased;
        data = input.fill_buf() => match data {
            Ok(bytes) if !bytes.is_empty() => Err(Why::InvalidRequest),
            _ => Err(Why::Expired),
        },
        result = timeout(STEP, work) => result.map_err(|_| Why::TimeLimit)?,
    }
}

async fn session<T: Tv>(
    dir: &Path,
    deadline: Instant,
    input: &mut (impl AsyncBufRead + Unpin),
    output: &mut (impl AsyncWrite + Unpin),
    discover: impl Future<Output = Run<Vec<T>>>,
) -> Run<()> {
    state::directory(dir).map_err(|_| Why::EnrollmentInvalid)?;
    let _held = execute::lock(dir).map_err(|reason| match reason {
        execute::Code::Busy => Why::Busy,
        _ => Why::InternalError,
    })?;
    state::vacant(dir).map_err(|_| Why::EnrollmentInvalid)?;
    let choices = step(input, discover).await?;
    if choices.is_empty() {
        return Err(Why::NoDevices);
    }
    let devices: Vec<_> = choices
        .iter()
        .take(web::MAX_CHOICES)
        .enumerate()
        .map(|(i, tv)| json!({"id": i.to_string(), "name": tv.name()}))
        .collect();
    say(output, json!({"status":"choose", "devices":devices})).await?;
    let Ask::Select { id } = ask(input).await? else {
        return Err(Why::InvalidRequest);
    };
    let index = id
        .parse::<usize>()
        .ok()
        .filter(|&i| i < devices.len() && i.to_string() == id)
        .ok_or(Why::InvalidRequest)?;
    let selected = &choices[index];

    // Keep the same handshake alive across the prompt. It must actually
    // request a code before we can send one, and cannot finish without it.
    let (prompt, requested) = oneshot::channel();
    let (answer, code) = oneshot::channel();
    let pairing = selected.verify(async move {
        let _ = prompt.send(());
        code.await.unwrap_or_default()
    });
    tokio::pin!(pairing);
    step(input, async {
        tokio::select! {
            _ = &mut pairing => Err(Why::PairingFailed),
            ready = requested => ready.map_err(|_| Why::PairingFailed),
        }
    })
    .await?;
    say(output, json!({"status":"code"})).await?;
    let Ask::Code { code } = ask(input).await? else {
        return Err(Why::InvalidRequest);
    };
    if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Why::InvalidRequest);
    }
    answer.send(code).map_err(|_| Why::PairingFailed)?;
    let bytes = step(input, pairing).await?;
    let (id, pairing) = Package::decode(bytes.as_slice()).map_err(|_| Why::PairingFailed)?;
    // A suspended process can resume with both the deadline and a reply ready.
    if Instant::now() >= deadline {
        return Err(Why::Expired);
    }
    state::save_record(dir, &id, &pairing, Platform::Tvos).map_err(|_| Why::EnrollmentInvalid)
}

async fn serve<T: Tv>(
    dir: &Path,
    enabled: bool,
    input: &mut (impl AsyncBufRead + Unpin),
    output: &mut (impl AsyncWrite + Unpin),
    discover: impl Future<Output = Run<Vec<T>>>,
) -> Result<()> {
    let deadline = Instant::now() + LIFE;
    let result = if enabled {
        timeout_at(deadline, session(dir, deadline, input, output, discover))
            .await
            .unwrap_or(Err(Why::Expired))
    } else {
        Err(Why::InvalidRequest)
    };
    let line = match result {
        Ok(()) => json!({"status":"ok"}),
        Err(code) => json!({"status":"error","code":code}),
    };
    say(output, line)
        .await
        .map_err(|_| "nobody took the answer")
}

pub(super) async fn run(dir: &Path, output: std::fs::File) -> Result<()> {
    // Use async pipes. A blocking stdin read could outlive expiry or hold the
    // runtime open after cancellation.
    let mut output = Sender::from_file(output).map_err(|_| "expected the worker's output pipe")?;
    let stdin = std::io::stdin()
        .as_fd()
        .try_clone_to_owned()
        .and_then(Receiver::from_owned_fd);
    let Ok(stdin) = stdin else {
        return say(
            &mut output,
            json!({"status":"error","code":Why::InvalidRequest}),
        )
        .await
        .map_err(|_| "nobody took the answer");
    };
    let enabled = std::env::var("SIDELIGHT_ALLOW_WEB_SETUP").as_deref() == Ok("1")
        && state::platform() == Ok(Platform::Tvos);
    serve(
        dir,
        enabled,
        &mut BufReader::new(stdin),
        &mut output,
        async { web::discover().await.map_err(|_| Why::DiscoveryFailed) },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::super::scratch;
    use super::*;
    use idevice::remote_pairing::RpPairingFile;
    use std::os::unix::fs::MetadataExt;
    use std::sync::Arc;
    use tokio::sync::Notify;

    const SELECT: &str = r#"{"action":"select","id":"1"}"#;
    const CODE: &str = r#"{"action":"code","code":"001234"}"#;
    const ID: &str = "00000000-0000000000000001";

    enum Fake {
        Other,
        Tv,
        Stalled,
        CancelAfterPin(Arc<Notify>),
        NoPrompt,
        Invalid,
    }

    impl Tv for Fake {
        fn name(&self) -> &str {
            if matches!(self, Self::Other) {
                "Kitchen"
            } else {
                "Den"
            }
        }

        async fn verify(&self, pin: impl Future<Output = String>) -> Run<Vec<u8>> {
            if matches!(self, Self::Other) {
                panic!("contacted an unselected TV")
            }
            if !matches!(self, Self::NoPrompt) && pin.await != "001234" {
                return Err(Why::PairingFailed);
            }
            match self {
                Self::Stalled => std::future::pending().await,
                Self::CancelAfterPin(received) => {
                    received.notify_one();
                    std::future::pending().await
                }
                Self::Invalid => Ok(b"not a TV pairing".to_vec()),
                _ => {
                    let mut fake = RpPairingFile::generate("new-tv");
                    fake.alt_irk = Some(vec![42; 16]);
                    Package::encode(ID, "AppleTV14,1", &fake).map_err(|_| Why::PairingFailed)
                }
            }
        }
    }

    async fn conversation(dir: &Path, tv: Fake, requests: &[&str]) -> Vec<Value> {
        let cancel = match &tv {
            Fake::CancelAfterPin(received) => Some(received.clone()),
            _ => None,
        };
        let (api, helper) = tokio::io::duplex(2048);
        let (read, mut write) = tokio::io::split(api);
        let (input, mut output) = tokio::io::split(helper);
        let helper = async move {
            serve(dir, true, &mut BufReader::new(input), &mut output, async {
                Ok(vec![Fake::Other, tv])
            })
            .await
            .unwrap();
        };
        let api = async move {
            let mut answers = Vec::new();
            let mut requests = requests.iter();
            let mut lines = BufReader::new(read).lines();
            while let Some(line) = lines.next_line().await.unwrap() {
                let value: Value = serde_json::from_str(&line).unwrap();
                if value["status"] == "choose" || value["status"] == "code" {
                    assert!(matches!(execute::lock(dir), Err(execute::Code::Busy)));
                    assert!(!dir.join(state::RECORD).exists());
                    if let Some(request) = requests.next() {
                        write
                            .write_all(format!("{request}\n").as_bytes())
                            .await
                            .unwrap();
                        if value["status"] == "code"
                            && let Some(received) = &cancel
                        {
                            received.notified().await;
                            write.shutdown().await.unwrap();
                        }
                    } else {
                        write.shutdown().await.unwrap();
                    }
                }
                answers.push(value);
            }
            answers
        };
        let ((), replies) = tokio::join!(helper, api);
        assert!(execute::lock(dir).is_ok());
        replies
    }

    #[tokio::test]
    async fn only_the_chosen_tv_is_paired_and_saved_after_the_code() {
        let dir = scratch().unwrap();
        let replies = conversation(dir.path(), Fake::Tv, &[SELECT, CODE]).await;
        assert_eq!(
            replies,
            [
                json!({"status":"choose","devices":[{"id":"0","name":"Kitchen"},{"id":"1","name":"Den"}]}),
                json!({"status":"code"}),
                json!({"status":"ok"}),
            ]
        );
        let saved = dir.path().join(state::RECORD);
        assert_eq!(saved.metadata().unwrap().mode() & 0o777, 0o600);
        let before = std::fs::read(&saved).unwrap();
        let record: plist::Dictionary = plist::from_bytes(&before).unwrap();
        assert_eq!(record["device"].as_string(), Some(ID));
        assert_eq!(record["platform"].as_string(), Some("tvos"));
        let again = conversation(dir.path(), Fake::Tv, &[]).await;
        assert_eq!(
            again,
            [json!({"status":"error","code":"enrollment_invalid"})]
        );
        assert!(std::fs::read(&saved).unwrap() == before);
    }

    #[tokio::test]
    async fn strict_order_bounded_input_and_no_echo_of_untrusted_data() {
        let dir = scratch().unwrap();
        let bad = "x".repeat(LINE as usize + 1);
        for requests in [
            vec![bad.as_str()],
            vec![CODE],
            vec![r#"{"action":"select","id":"01"}"#],
            vec![r#"{"action":"select","id":"2"}"#],
            vec![r#"{"action":"select","id":"32"}"#],
            vec![r#"{"action":"select","id":"1","address":"192.0.2.1"}"#],
            vec![r#"{"action":"select","id":"1","setupId":"private"}"#],
            vec![SELECT, SELECT],
            vec![SELECT, r#"{"action":"code","code":"12345"}"#],
            vec![SELECT, r#"{"action":"code","code":"12345a"}"#],
            vec![
                SELECT,
                r#"{"action":"code","code":"001234","url":"private"}"#,
            ],
        ] {
            let replies = conversation(dir.path(), Fake::Tv, &requests).await;
            assert_eq!(
                replies.last().unwrap(),
                &json!({"status":"error","code":"invalid_request"})
            );
        }
        assert!(!dir.path().join(state::RECORD).exists());
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_refusal_and_timeout_release_the_slot_without_a_save() {
        let dir = scratch().unwrap();
        for (tv, requests, expected) in [
            (Fake::Tv, vec![], "expired"),
            (Fake::Tv, vec![SELECT], "expired"),
            (
                Fake::CancelAfterPin(Arc::new(Notify::new())),
                vec![SELECT, CODE],
                "expired",
            ),
            (Fake::NoPrompt, vec![SELECT], "pairing_failed"),
            (
                Fake::Tv,
                vec![SELECT, r#"{"action":"code","code":"987654"}"#],
                "pairing_failed",
            ),
            (Fake::Invalid, vec![SELECT, CODE], "pairing_failed"),
            (Fake::Stalled, vec![SELECT, CODE], "time_limit"),
        ] {
            let replies = conversation(dir.path(), tv, &requests).await;
            assert_eq!(
                replies.last().unwrap(),
                &json!({"status":"error","code":expected})
            );
            assert!(!dir.path().join(state::RECORD).exists());
        }
        let (read, _open) = tokio::io::duplex(1024);
        let mut output = Vec::new();
        let start = Instant::now();
        serve(
            dir.path(),
            true,
            &mut BufReader::new(read),
            &mut output,
            async { Ok(vec![Fake::Tv]) },
        )
        .await
        .unwrap();
        assert_eq!(start.elapsed(), LIFE);
        let line = output.split(|&b| b == b'\n').nth(1).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(line).unwrap(),
            json!({"status":"error","code":"expired"})
        );
        assert!(execute::lock(dir.path()).is_ok());
        assert!(!dir.path().join(state::RECORD).exists());
    }
}
