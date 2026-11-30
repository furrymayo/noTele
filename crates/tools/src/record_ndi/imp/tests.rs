//! Tests of `record-ndi` (card M2-01). A GStreamer test source stands in
//! for the sender (`--test-source`); the NDI part is covered by
//! `notele_io::ndi` tests and, without the runtime, by the "NDI
//! unavailable" case here. Needs GStreamer and the FFmpeg CLI.

use super::*;

fn s(a: &[&str]) -> Vec<String> {
    a.iter().map(|x| (*x).to_owned()).collect()
}

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("notele-record-ndi-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

const GOOD: &str = "videotestsrc pattern=smpte ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=60000/1001,interlace-mode=progressive";

#[test]
fn parses_the_documented_forms() {
    assert_eq!(
        parse(&s(&["--list"])).unwrap(),
        Cmd::List {
            wait: Duration::from_secs(3)
        }
    );
    let Cmd::Record(r) = parse(&s(&[
        "--source",
        "HOST (Cam 1)",
        "--out",
        "a.mov",
        "--seconds",
        "60",
    ]))
    .unwrap() else {
        panic!()
    };
    assert_eq!(
        r.source,
        RecordFrom::Ndi(SenderRef::Name("HOST (Cam 1)".into()))
    );
    assert_eq!(r.frames, 3596);
    let Cmd::Record(r) = parse(&s(&[
        "--source",
        "sender-host:5961",
        "--out",
        "a.mov",
        "--frames",
        "10",
    ]))
    .unwrap() else {
        panic!()
    };
    assert_eq!(
        r.source,
        RecordFrom::Ndi(SenderRef::Address("sender-host:5961".into()))
    );
    assert_eq!(r.frames, 10);
    assert_eq!(r.clock, SenderClock::Timecode);
    let Cmd::Record(r) = parse(&s(&[
        "--source",
        "X (y)",
        "--out",
        "a.mov",
        "--frames",
        "1",
        "--clock",
        "timestamp",
    ]))
    .unwrap() else {
        panic!()
    };
    assert_eq!(r.clock, SenderClock::Timestamp);
    for bad in [
        &[
            "--source", "X (y)", "--out", "a.mov", "--frames", "1", "--clock", "wall",
        ][..],
        &["--list", "--out", "a.mov"][..],
        &["--source", "X (y)", "--out", "a.mov"],
        &["--source", "X (y)", "--frames", "3"],
        &["--out", "a.mov", "--frames", "3"],
        &["--source", "X (y)", "--out", "a.mov", "--frames", "0"],
        &["--source", "X (y)", "--out", "a.mov", "--seconds", "-1"],
        &["--bogus"],
    ] {
        assert!(parse(&s(bad)).is_err(), "{bad:?}");
    }
    assert_eq!(frames_in(Duration::from_secs(1)), 59);
    assert_eq!(frames_in(Duration::from_millis(1)), 1);
}

#[test]
fn records_a_widened_prores_clip_and_passes_t_fileio() {
    if !ff::tools_present() {
        assert!(
            std::env::var_os("NOTELE_REQUIRE_FFMPEG").is_none(),
            "{}",
            ff::NOT_RUN_REASON
        );
        eprintln!("NOT RUN: {}", ff::NOT_RUN_REASON);
        return;
    }
    let d = scratch("ok");
    let out = d.join("clip-001.mov");
    let ok = main(&s(&[
        "--test-source",
        GOOD,
        "--out",
        out.to_str().unwrap(),
        "--frames",
        "24",
    ]))
    .unwrap();
    assert!(ok);
    assert!(out.is_file());
    assert!(!recording_path(&out).exists());
    let side: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(d.join("clip-001.mov.record.json")).unwrap())
            .unwrap();
    assert_eq!(side["frames"], 24);
    assert_eq!(side["is_ndi"], false);
    assert_eq!(side["widened_8_to_10"], true);
    assert_eq!(side["source"], "TEST SOURCE, not NDI, not footage");
    assert_eq!(side["sha256"].as_str().unwrap(), sha256(&out).unwrap());
    let p = ff::ffprobe(&out).unwrap();
    assert!(ff::probe_problems_for(&p, "prores", 24, 1920, 1080).is_empty());
    assert_eq!(prores_profile(&out).unwrap(), "HQ");
    // Never overwritten without --overwrite.
    let again = main(&s(&[
        "--test-source",
        GOOD,
        "--out",
        out.to_str().unwrap(),
        "--frames",
        "2",
    ]));
    assert!(again.unwrap_err().contains("exists"));
    // Names that SHA256SUMS and the manifest would refuse.
    for bad in ["cam 1.mov", "cam1.mp4", ".cam1.mov", "cam1(1).mov"] {
        let e = main(&s(&[
            "--test-source",
            GOOD,
            "--out",
            d.join(bad).to_str().unwrap(),
            "--frames",
            "2",
        ]))
        .unwrap_err();
        assert!(e.contains("file name must end in .mov"), "{bad}: {e}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn refuses_other_formats_and_lost_frames_and_leaves_nothing() {
    if !ff::tools_present() {
        assert!(
            std::env::var_os("NOTELE_REQUIRE_FFMPEG").is_none(),
            "{}",
            ff::NOT_RUN_REASON
        );
        eprintln!("NOT RUN: {}", ff::NOT_RUN_REASON);
        return;
    }
    let d = scratch("refuse");
    for (i, desc) in [
        "videotestsrc ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=50/1",
        "videotestsrc ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=60/1",
        "videotestsrc ! video/x-raw,format=UYVY,width=1280,height=720,framerate=60000/1001",
        "videotestsrc ! video/x-raw,format=BGRA,width=1920,height=1080,framerate=60000/1001",
        // Lost frames: about one in three dropped.
        "videotestsrc ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=60000/1001 ! identity drop-probability=0.3",
        // The sender stops before the requested length.
        "videotestsrc num-buffers=5 ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=60000/1001",
    ]
    .iter()
    .enumerate()
    {
        let out = d.join(format!("refused-{i}.mov"));
        let ok = main(&s(&["--test-source", desc, "--out", out.to_str().unwrap(), "--frames", "30"]))
            .unwrap();
        assert!(!ok, "{desc}");
        assert!(!out.exists(), "{desc}");
        assert!(!recording_path(&out).exists(), "{desc}");
    }
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn without_the_runtime_ndi_is_reported_unavailable() {
    match ndi::availability() {
        Availability::Available { .. } => {
            eprintln!("NDI available on this host: the no-runtime case is not exercised here");
            assert!(main(&s(&["--list", "--wait", "1"])).unwrap());
        }
        Availability::Unavailable(_) => {
            let e = main(&s(&["--list", "--wait", "0.1"])).unwrap_err();
            assert!(e.starts_with("NDI unavailable: "), "{e}");
            if ff::tools_present() {
                let d = scratch("unavail");
                let out = d.join("x.mov");
                let e = main(&s(&[
                    "--source",
                    "NOBODY (none)",
                    "--out",
                    out.to_str().unwrap(),
                    "--frames",
                    "3",
                ]))
                .unwrap_err();
                assert!(e.starts_with("NDI unavailable: "), "{e}");
                assert!(!out.exists() && !recording_path(&out).exists());
                let _ = std::fs::remove_dir_all(&d);
            }
        }
    }
}
