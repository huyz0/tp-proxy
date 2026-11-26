use std::time::{Duration, UNIX_EPOCH};

use tpx_core::capture::{CaptureRecord, Producer, RecordMeta, Topic};
use tpx_core::{LogicalNamespace, PhysicalNamespace, Region, Route, TenantId};
use tpx_testkit::InMemoryProducer;

use super::*;

const OPTS: Options = Options {
    segment_bytes: 1 << 20,
    max_bytes: 1 << 30,
};

fn entry(id: &str) -> Entry {
    Entry {
        topic: Topic::Mutations,
        record: CaptureRecord {
            meta: RecordMeta {
                request_id: id.into(),
                record_id: None,
                tenant: TenantId::parse("acme").unwrap(),
                logical: LogicalNamespace::parse("orders").unwrap(),
                physical: PhysicalNamespace::parse("t_acme__orders").unwrap(),
                region: Region::parse("b").unwrap(),
                route: Route::Write,
                method: "POST".into(),
                captured_at: UNIX_EPOCH + Duration::from_secs(1_795_536_794),
                status: Some(200),
                content_type: Some("application/json".into()),
                claim_check: None,
                dead_letter: None,
            },
            value: format!(r#"{{"upsert_rows":[{{"id":"{id}"}}]}}"#).into_bytes(),
        },
    }
}

fn ids(v: &[(u64, Entry)]) -> Vec<String> {
    v.iter()
        .map(|(_, e)| e.record.meta.request_id.clone())
        .collect()
}

fn append(s: &mut Spool, names: &[&str]) -> u64 {
    let batch: Vec<Entry> = names.iter().map(|n| entry(n)).collect();
    s.append(&batch).unwrap()
}

#[test]
fn records_come_back_in_order_and_acks_move_the_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    assert_eq!(append(&mut s, &["a", "b"]), 0);
    assert_eq!(append(&mut s, &["c"]), 2);
    let got = s.unsent(10).unwrap();
    assert_eq!(ids(&got), ["a", "b", "c"]);
    assert_eq!(got[0].1, entry("a"));
    assert!(s.unsent(10).unwrap().is_empty());
    assert_eq!(s.unacked(), 3);
    // Out of order: the watermark only covers the acknowledged prefix.
    s.ack(1);
    assert_eq!(s.unacked(), 3);
    s.ack(0);
    assert_eq!(s.unacked(), 1);
    s.ack(0);
    s.ack(99);
    s.checkpoint().unwrap();
    s.checkpoint().unwrap();
    drop(s);
    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    assert_eq!(ids(&s.unsent(10).unwrap()), ["c"]);
    assert_eq!(s.next_seq(), 3);
}

/// P09-AC5, tier 1: records spooled but not acknowledged when the bridge
/// dies are sent again after restart, and with an idempotent broker each
/// is delivered once and none is lost.
#[tokio::test(start_paused = true)]
async fn p09_ac5_unacknowledged_records_survive_a_crash_and_are_delivered_once() {
    let dir = tempfile::tempdir().unwrap();
    let kafka = InMemoryProducer::new();
    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    append(&mut s, &["a", "b", "c", "d"]);
    // a and b are acknowledged and checkpointed.
    for (seq, e) in s.unsent(2).unwrap() {
        kafka.enqueue(e.topic, &e.record).unwrap().await.unwrap();
        s.ack(seq);
    }
    s.checkpoint().unwrap();
    // c and d are sent, then the broker goes quiet and the bridge dies.
    kafka.hold();
    let pending: Vec<_> = s
        .unsent(10)
        .unwrap()
        .into_iter()
        .map(|(_, e)| kafka.enqueue(e.topic, &e.record).unwrap())
        .collect();
    drop(s);
    drop(pending);
    kafka.lose_held();

    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    kafka.release();
    for (seq, e) in s.unsent(10).unwrap() {
        kafka.enqueue(e.topic, &e.record).unwrap().await.unwrap();
        s.ack(seq);
    }
    s.checkpoint().unwrap();
    let delivered: Vec<String> = kafka
        .records(Topic::Mutations)
        .into_iter()
        .map(|r| r.meta.request_id)
        .collect();
    assert_eq!(delivered, ["a", "b", "c", "d"]);
    assert_eq!(s.unacked(), 0);
}

#[test]
fn rewind_sends_again_from_a_failed_record_but_not_before_the_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Spool::open(dir.path(), SMALL).unwrap();
    append(&mut s, &["a", "b", "c"]);
    assert_eq!(s.unsent(10).unwrap().len(), 3);
    s.ack(0);
    s.rewind(1).unwrap();
    assert_eq!(ids(&s.unsent(10).unwrap()), ["b", "c"]);
    s.rewind(0).unwrap();
    assert_eq!(ids(&s.unsent(10).unwrap()), ["b", "c"]);
    s.rewind(3).unwrap();
    assert!(s.unsent(10).unwrap().is_empty());
}

#[test]
fn a_torn_tail_is_truncated_and_appends_continue() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    append(&mut s, &["a", "b"]);
    let size = s.bytes();
    drop(s);
    let seg = dir.path().join(segment_name(0));
    let whole = frame::encode(&entry("c"));
    let mut f = OpenOptions::new().append(true).open(&seg).unwrap();
    f.write_all(&whole[..whole.len() / 2]).unwrap();
    drop(f);
    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    assert_eq!(s.bytes(), size);
    assert_eq!(fs::metadata(&seg).unwrap().len(), size);
    append(&mut s, &["d"]);
    assert_eq!(ids(&s.unsent(10).unwrap()), ["a", "b", "d"]);
}

#[test]
fn a_bad_checksum_at_the_tail_is_also_torn() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    append(&mut s, &["a"]);
    drop(s);
    let seg = dir.path().join(segment_name(0));
    let mut bad = frame::encode(&entry("b"));
    let last = bad.len() - 1;
    bad[last] ^= 0xff;
    OpenOptions::new()
        .append(true)
        .open(&seg)
        .unwrap()
        .write_all(&bad)
        .unwrap();
    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    assert_eq!(ids(&s.unsent(10).unwrap()), ["a"]);
}

const SMALL: Options = Options {
    segment_bytes: 1,
    max_bytes: 1 << 30,
};

#[test]
fn segments_roll_and_acknowledged_ones_are_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Spool::open(dir.path(), SMALL).unwrap();
    append(&mut s, &["a", "b", "c"]);
    let segs = || {
        let mut v: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| {
                std::path::Path::new(n)
                    .extension()
                    .is_some_and(|x| x == "seg")
            })
            .collect();
        v.sort();
        v
    };
    assert_eq!(segs().len(), 3);
    let got = s.unsent(2).unwrap();
    assert_eq!(ids(&got), ["a", "b"]);
    s.ack(0);
    s.ack(1);
    s.checkpoint().unwrap();
    assert_eq!(segs(), [segment_name(2)]);
    assert_eq!(ids(&s.unsent(10).unwrap()), ["c"]);
    s.ack(2);
    s.checkpoint().unwrap();
    assert_eq!(segs(), [segment_name(2)], "the active segment stays");
    drop(s);
    let mut s = Spool::open(dir.path(), SMALL).unwrap();
    assert!(s.unsent(10).unwrap().is_empty());
    assert_eq!(append(&mut s, &["d"]), 3);
    assert_eq!(ids(&s.unsent(10).unwrap()), ["d"]);
}

#[test]
fn reopening_mid_segment_resumes_at_the_watermark() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    append(&mut s, &["a", "b", "c"]);
    s.unsent(1).unwrap();
    s.ack(0);
    s.checkpoint().unwrap();
    drop(s);
    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    let got = s.unsent(10).unwrap();
    assert_eq!(got.iter().map(|(q, _)| *q).collect::<Vec<_>>(), [1, 2]);
}

#[test]
fn corruption_before_the_tail_refuses_to_open() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Spool::open(dir.path(), SMALL).unwrap();
    append(&mut s, &["a", "b"]);
    drop(s);
    let first = dir.path().join(segment_name(0));
    let mut b = fs::read(&first).unwrap();
    b[HEADER + 2] ^= 0xff;
    fs::write(&first, b).unwrap();
    let e = Spool::open(dir.path(), SMALL).unwrap_err();
    assert!(
        matches!(&e, SpoolError::Corrupt(n) if *n == segment_name(0)),
        "{e}"
    );
}

#[test]
fn a_full_spool_takes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let one = frame::encode(&entry("a")).len() as u64;
    let mut s = Spool::open(
        dir.path(),
        Options {
            segment_bytes: 1 << 20,
            max_bytes: one * 2,
        },
    )
    .unwrap();
    append(&mut s, &["a"]);
    let e = s.append(&[entry("b"), entry("c")]).unwrap_err();
    assert!(matches!(e, SpoolError::Full), "{e}");
    assert_eq!(s.next_seq(), 1);
    append(&mut s, &["b"]);
    assert_eq!(s.bytes(), one * 2);
}

#[test]
fn frames_refuse_what_they_did_not_write() {
    let f = frame::encode(&entry("a"));
    assert!(matches!(frame::decode(&f), frame::Read::Frame(_, n) if n == f.len()));
    assert_eq!(frame::decode(&f[..3]), frame::Read::Short);
    assert_eq!(frame::decode(&f[..f.len() - 1]), frame::Read::Short);
    // A valid checksum over a payload that is not a record.
    let junk = [9u8, 0, 0, 0];
    let mut bad = 4u32.to_le_bytes().to_vec();
    bad.extend_from_slice(&crc32fast::hash(&junk).to_le_bytes());
    bad.extend_from_slice(&junk);
    assert_eq!(frame::decode(&bad), frame::Read::Corrupt);
    let mut dl = entry("a");
    dl.topic = Topic::DeadLetter;
    dl.record.meta.status = None;
    dl.record.meta.dead_letter = Some(tpx_core::capture::DeadLetterReason::NoOutcome);
    let f = frame::encode(&dl);
    assert!(matches!(frame::decode(&f), frame::Read::Frame(e, _) if *e == dl));
}

/// P14-AC5: a batch whose write fails part way leaves no trace: the
/// records before it and after it read back, now and after a reopen.
#[test]
fn p14_ac5_a_failed_append_rolls_back_to_the_last_whole_frame() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    append(&mut s, &["a"]);
    let len = s.bytes();
    s.fail_frame = Some(1);
    let batch = [entry("b"), entry("c")];
    assert!(matches!(s.append(&batch), Err(SpoolError::Io(_))));
    assert_eq!(s.bytes(), len, "the torn batch is cut off");
    assert_eq!(s.next_seq(), 1);
    assert_eq!(append(&mut s, &["d"]), 1);
    assert_eq!(ids(&s.unsent(10).unwrap()), ["a", "d"]);
    drop(s);
    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    assert_eq!(ids(&s.unsent(10).unwrap()), ["a", "d"], "after a restart");
}

/// P14-AC5: the same when the failing frame had opened a new segment.
#[test]
fn p14_ac5_a_failed_roll_removes_the_segment_it_opened() {
    let dir = tempfile::tempdir().unwrap();
    let small = Options {
        segment_bytes: 1,
        max_bytes: 1 << 30,
    };
    let mut s = Spool::open(dir.path(), small).unwrap();
    append(&mut s, &["a"]);
    let read = s.unsent(10).unwrap();
    assert_eq!(ids(&read), ["a"]);
    s.fail_frame = Some(0);
    assert!(s.append(&[entry("b")]).is_err());
    let segs = || {
        fs::read_dir(dir.path())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .path()
                    .extension()
                    .is_some_and(|x| x == "seg")
            })
            .count()
    };
    assert_eq!(segs(), 1, "the new segment is gone");
    append(&mut s, &["c"]);
    assert_eq!(ids(&s.unsent(10).unwrap()), ["c"]);
    drop(s);
    let mut s = Spool::open(dir.path(), small).unwrap();
    assert_eq!(ids(&s.unsent(10).unwrap()), ["a", "c"]);
}

/// P14-AC5: a sync that fails after every frame is written rolls the batch
/// back too.
#[test]
fn p14_ac5_a_failed_sync_rolls_the_batch_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    append(&mut s, &["a"]);
    let len = s.bytes();
    s.fail_sync = true;
    assert!(s.append(&[entry("b"), entry("c")]).is_err());
    assert_eq!(s.bytes(), len);
    assert_eq!(append(&mut s, &["d"]), 1);
    drop(s);
    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    assert_eq!(ids(&s.unsent(10).unwrap()), ["a", "d"]);
}

/// P14-AC5: when cutting the batch off fails as well, the spool refuses
/// appends until a retry of the cut succeeds, and never reads the batch.
#[test]
fn p14_ac5_a_failed_cleanup_is_retried_before_the_next_append() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    append(&mut s, &["a"]);
    s.fail_frame = Some(1);
    s.fail_cleanups = 2;
    assert!(s.append(&[entry("b"), entry("c")]).is_err());
    assert_eq!(ids(&s.unsent(10).unwrap()), ["a"], "the batch is forgotten");
    assert!(
        s.append(&[entry("d")]).is_err(),
        "the retry failed: refused"
    );
    assert_eq!(append(&mut s, &["e"]), 1, "the retry succeeded");
    assert_eq!(ids(&s.unsent(10).unwrap()), ["e"]);
    drop(s);
    let mut s = Spool::open(dir.path(), OPTS).unwrap();
    assert_eq!(ids(&s.unsent(10).unwrap()), ["a", "e"], "after a restart");
}
