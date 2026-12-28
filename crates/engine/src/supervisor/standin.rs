//! `notele-supervisor stand-in`: a stand-in child for the supervisor's own
//! tests and drills. It writes the status block a render or control would
//! write (its own pid, the channel core's `RunId` when there is one) every
//! `beat`, and can be told to exit after a while or never to beat. It does
//! nothing else: no GPU, no API, no video. It is never named in a shipped
//! unit or configuration.

use std::time::Duration;

use notele_core::ChannelId;
use notele_core::time::RunId;
use notele_ipc::status::STATUS_COUNTERS;
use notele_ipc::{ProcessRole, ShmNames, StatusReader, StatusWriter, now};

/// What the stand-in does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StandIn {
    pub role: ProcessRole,
    pub prefix: String,
    pub channel: Option<ChannelId>,
    pub beat: Duration,
    /// Never beat (a child stuck in start-up).
    pub silent: bool,
    /// Exit with code 3 after this long.
    pub exit_after: Option<Duration>,
}

/// Runs the stand-in; returns when `exit_after` has passed.
pub fn run(s: &StandIn) -> Result<(), String> {
    let names = ShmNames::new(&s.prefix).map_err(|e| e.to_string())?;
    let name = names.status(s.role, s.channel);
    let core = s
        .channel
        .map(|c| names.status(ProcessRole::VideoCore, Some(c)));
    let (mut w, _) =
        StatusWriter::open_or_create(&name, s.role, s.channel).map_err(|e| e.to_string())?;
    let t0 = now().0;
    let mut k = 0u64;
    loop {
        let t = now().0;
        if s.exit_after
            .is_some_and(|d| t.saturating_sub(t0) >= d.as_nanos() as u64)
        {
            return Ok(());
        }
        if !s.silent {
            let run = core
                .as_deref()
                .and_then(|c| StatusReader::open(c).ok())
                .and_then(|r| r.heartbeat().ok())
                .map_or(RunId(0), |h| h.run);
            k += 1;
            let mut counters = [0u64; STATUS_COUNTERS];
            counters[0] = k;
            w.beat(run, 0, None, &counters).map_err(|e| e.to_string())?;
        }
        std::thread::sleep(s.beat);
    }
}
