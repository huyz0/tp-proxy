use super::*;

/// The replay job the user guide shows (P12-AC5) parses.
#[test]
fn the_guide_job_parses() {
    let text = include_str!("../../../../deploy/replay/job.json");
    let f = Map(BTreeMap::from([(
        PathBuf::from("/run/secrets/globex-token"),
        b"Bearer t\n".to_vec(),
    )]));
    let j = Job::parse_with(text, &f).unwrap();
    assert_eq!(j.max_in_flight, 16);
}
