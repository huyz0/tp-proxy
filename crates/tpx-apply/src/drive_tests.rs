use std::collections::{BTreeMap, BTreeSet};

use futures_util::stream;
use tpx_core::Route;

use super::*;
use crate::outcome::Failure;
use crate::testing::{record, rig, sent};

/// Notes every end and every checkpoint, and checks as it goes that a
/// checkpoint never passes a record not yet reported.
#[derive(Default)]
struct Notes {
    done: Vec<Done>,
    checkpoints: Vec<BTreeMap<i32, i64>>,
    finished: BTreeSet<(i32, i64)>,
    /// Failures finish too (`OnFailure::Skip`).
    failures_finish: bool,
}

impl Sink for Notes {
    fn done(&mut self, d: &Done) {
        if self.failures_finish || !matches!(d.verdict, Verdict::Failed(_)) {
            self.finished.insert((d.partition, d.offset));
        }
        self.done.push(d.clone());
    }

    fn checkpoint(&mut self, offsets: &BTreeMap<i32, i64>) {
        for (p, upto) in offsets {
            for o in 0..*upto {
                assert!(self.finished.contains(&(*p, o)), "{p}:{o} passed open");
            }
        }
        self.checkpoints.push(offsets.clone());
    }
}

fn entry(partition: i32, offset: i64, id: &str, logical: &str, row: u32) -> Entry {
    let body = format!(r#"{{"upsert_rows":[{{"id":{row},"n":{offset}}}]}}"#);
    let record = record("acme", logical, Route::Write, id, &body);
    Entry {
        partition,
        offset,
        target: record.meta.logical.clone(),
        record,
    }
}

/// P15-AC6: each request id once, a namespace's writes in order behind a
/// retried one, and a checkpoint that never passes an open record.
#[tokio::test(start_paused = true)]
async fn p15_ac6_driving_dedupes_keeps_order_and_checkpoints() {
    let r = rig();
    r.transport()
        .by_path
        .lock()
        .unwrap()
        .push(("/v2/namespaces/t_acme__a".into(), 429));
    let entries = vec![
        entry(0, 0, "r1", "a", 1),
        entry(0, 1, "r2", "b", 1),
        entry(0, 2, "r3", "a", 1),
        entry(1, 0, "r1", "a", 1),
        entry(1, 1, "r4", "b", 2),
    ];
    let mut notes = Notes::default();
    let options = DriveOptions {
        max_in_flight: 4,
        ..DriveOptions::default()
    };
    let s = drive(&r.applier, stream::iter(entries), options, &mut notes).await;
    assert_eq!(
        s,
        Summary {
            applied: 4,
            skipped: 1,
            failed: 0,
            stopped_on_failure: false
        }
    );
    let dup: Vec<_> = notes
        .done
        .iter()
        .filter(|d| d.verdict == Verdict::Skipped(Skip::Duplicate))
        .map(|d| (d.partition, d.offset))
        .collect();
    assert_eq!(dup, [(1, 0)]);
    // a's first write was answered 429, so its second waited behind it.
    let a: Vec<_> = sent(&r)
        .into_iter()
        .filter(|x| x.1 == "/v2/namespaces/t_acme__a")
        .map(|x| x.3["upsert_rows"][0]["n"].clone())
        .collect();
    assert_eq!(a, [0, 2], "the mock saw a's writes in capture order");
    // Applied ones only: the duplicate of r1 is reported when it is read.
    let order: Vec<&str> = notes
        .done
        .iter()
        .filter(|d| matches!(d.verdict, Verdict::Applied { .. }))
        .map(|d| d.request_id.as_str())
        .collect();
    assert!(
        order.iter().position(|i| *i == "r2") < order.iter().position(|i| *i == "r1"),
        "b ran while a retried: {order:?}"
    );
    assert_eq!(
        notes.checkpoints.last().unwrap(),
        &BTreeMap::from([(0, 3), (1, 2)])
    );
}

/// P16-AC2: two writes that share a request id are two records with two
/// record ids, and both are applied; a repeat of one record id is not.
#[tokio::test(start_paused = true)]
async fn p16_ac2_writes_sharing_a_request_id_are_both_applied() {
    let r = rig();
    let with_id = |offset, record_id: &str| {
        let mut e = entry(0, offset, "twin", "a", 1);
        e.record.meta.record_id = Some(record_id.to_owned());
        e
    };
    let entries = vec![with_id(0, "m1"), with_id(1, "m2"), with_id(2, "m1")];
    let mut notes = Notes::default();
    let s = drive(
        &r.applier,
        stream::iter(entries),
        DriveOptions::default(),
        &mut notes,
    )
    .await;
    assert_eq!((s.applied, s.skipped), (2, 1));
    let dup: Vec<_> = notes
        .done
        .iter()
        .filter(|d| d.verdict == Verdict::Skipped(Skip::Duplicate))
        .map(|d| d.offset)
        .collect();
    assert_eq!(dup, [2]);
}

#[tokio::test]
async fn a_failure_under_stop_stays_open_and_skip_passes_it() {
    for (on_failure, want) in [
        (OnFailure::Stop, BTreeMap::from([(0, 1)])),
        (OnFailure::Skip, BTreeMap::from([(0, 3)])),
    ] {
        let r = rig();
        let mut bad = entry(0, 1, "r2", "b", 1);
        bad.record.meta.status = Some(500);
        let entries = vec![entry(0, 0, "r1", "a", 1), bad, entry(0, 2, "r3", "c", 1)];
        let mut notes = Notes {
            failures_finish: on_failure == OnFailure::Skip,
            ..Notes::default()
        };
        let options = DriveOptions {
            max_in_flight: 1,
            dedupe_window: 8,
            on_failure,
        };
        let s = drive(&r.applier, stream::iter(entries), options, &mut notes).await;
        assert_eq!(s.failed, 1);
        assert_eq!(s.stopped_on_failure, on_failure == OnFailure::Stop);
        let failed = notes.done.iter().find(|d| d.offset == 1).unwrap();
        assert_eq!(failed.verdict, Verdict::Failed(Failure::NotAppliable));
        assert_eq!(notes.checkpoints.last().unwrap(), &want, "{on_failure:?}");
        let text = format!("{:?}", entry(0, 0, "r1", "a", 1));
        assert!(text.contains("value_len") && !text.contains("upsert_rows"));
    }
}

#[tokio::test]
async fn an_empty_stream_reports_nothing() {
    let r = rig();
    let mut notes = Notes::default();
    let s = drive(
        &r.applier,
        stream::iter(Vec::<Entry>::new()),
        DriveOptions::default(),
        &mut notes,
    )
    .await;
    assert_eq!(s, Summary::default());
    assert!(notes.done.is_empty() && notes.checkpoints.is_empty());
}
