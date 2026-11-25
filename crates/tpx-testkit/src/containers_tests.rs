use super::*;
use crate::services::{envoy, minifugu, mock_tpuf, redpanda};
use std::cell::Cell;

#[test]
fn create_args_carry_everything_the_service_declares() {
    let s = mock_tpuf().with_env("MOCK_LATENCY_MS", "5");
    assert_eq!(
        create_args(&s, "n1"),
        [
            "create",
            "--name",
            "n1-mock",
            "--network",
            "n1",
            "-p",
            "127.0.0.1::8080",
            "-e",
            "MOCK_LATENCY_MS=5",
            "tpx-mock-tpuf:dev"
        ]
    );
    let e = create_args(&envoy("x: 1", 10000, None), "n1");
    assert!(e.contains(&"127.0.0.1::9901".to_owned()), "{e:?}");
    let r = create_args(&redpanda(), "n2");
    assert!(
        r.contains(&"internal://n2-redpanda:9092".to_owned()),
        "{r:?}"
    );
    let image = r.iter().position(|a| a.contains("redpanda:v")).unwrap();
    assert_eq!(r[image + 1], "redpanda", "the command follows the image");
    assert!(create_args(&minifugu(), "n").ends_with(&["tpx-minifugu:0.2.2".to_owned()]));
    let v = create_args(&mock_tpuf().with_volume("run", "/run/tpx"), "n3");
    let at = v.iter().position(|a| a == "-v").unwrap();
    assert_eq!(v[at + 1], "n3-run:/run/tpx");
    let named = create_args(&mock_tpuf().with_dns_name("api.example.com"), "n4");
    let at = named.iter().position(|a| a == "--network-alias").unwrap();
    assert_eq!(named[at + 1], "api.example.com");
    let mut pinned = mock_tpuf();
    pinned.cpuset = Some("0-1".into());
    let args = create_args(&pinned, "n5");
    let at = args.iter().position(|a| a == "--cpuset-cpus").unwrap();
    assert_eq!(args[at + 1], "0-1");
}

#[test]
fn published_ports_parse_from_docker_port_output() {
    assert_eq!(parse_port("127.0.0.1:32768\n"), Some(32768));
    assert_eq!(parse_port("[::]:1\n0.0.0.0:2"), Some(2));
    assert_eq!(parse_port(""), None);
    assert_eq!(parse_port("127.0.0.1:x"), None);
}

#[tokio::test(start_paused = true)]
async fn waiting_retries_until_the_probe_succeeds_or_time_runs_out() {
    let calls = Cell::new(0);
    let probe = || {
        calls.set(calls.get() + 1);
        let n = calls.get();
        async move {
            if n < 3 {
                Err(format!("attempt {n}"))
            } else {
                Ok(())
            }
        }
    };
    let step = Duration::from_millis(100);
    wait_until(probe, Duration::from_secs(1), step)
        .await
        .unwrap();
    assert_eq!(calls.get(), 3);
    let never = || async { Err::<(), _>("refused".to_owned()) };
    let err = wait_until(never, Duration::from_millis(250), step)
        .await
        .unwrap_err();
    assert!(err.contains("refused") && err.contains("250ms"), "{err}");
}

/// Port 1 refuses at once, so this needs no listener and no sleep.
#[tokio::test]
async fn http_readiness_gives_up_with_the_last_error() {
    let err = wait_http("http://127.0.0.1:1/ready", Duration::ZERO, true)
        .await
        .unwrap_err();
    assert!(
        err.starts_with("http://127.0.0.1:1/ready: not ready"),
        "{err}"
    );
    let err = wait_http("http://127.0.0.1:1/", Duration::ZERO, false)
        .await
        .unwrap_err();
    assert!(err.contains("not ready"), "{err}");
}

#[test]
fn network_names_are_unique_and_docker_safe() {
    let a = network_name("p02 ac6/minifugu");
    let b = network_name("p02 ac6/minifugu");
    assert_ne!(a, b);
    assert!(a.starts_with("tpx-p02-ac6-minifugu-"), "{a}");
    assert!(a.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'));
}

/// A stand-in `docker`: it appends each call to `<dir>/calls`, answers
/// `create` with `cid`, `port` with `port_out`, `logs` with `the logs`, and
/// fails `create` when `create_fails` is set.
/// It runs as `sh <script>`: executing a file written moments earlier races
/// with other tests' forks (`Text file busy`).
fn fake_docker(
    test: &str,
    port_out: &str,
    create_fails: bool,
) -> (std::path::PathBuf, Vec<String>) {
    let dir = std::env::temp_dir().join(network_name(test));
    std::fs::create_dir_all(&dir).unwrap();
    let calls = dir.join("calls");
    let create = if create_fails {
        "echo 'no such image' >&2; exit 1"
    } else {
        "echo cid"
    };
    let script = format!(
        "echo \"$*\" >> '{}'\ncase \"$1\" in\n  create) {create} ;;\n  port) printf '{port_out}' ;;\n  logs) echo 'the logs' ;;\n  wait) echo 3 ;;\nesac\n",
        calls.display()
    );
    let script_path = dir.join("docker.sh");
    std::fs::write(&script_path, script).unwrap();
    (calls, vec!["sh".into(), script_path.display().to_string()])
}

fn args(program: &[String]) -> Vec<&str> {
    program.iter().map(String::as_str).collect()
}

fn calls(path: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(|l| {
            let words: Vec<_> = l.split_whitespace().take(2).collect();
            match words.as_slice() {
                ["cp", _] => "cp".to_owned(),
                w => w.join(" "),
            }
        })
        .collect()
}

/// Port 1 refuses at once, so readiness fails without a sleep.
#[tokio::test]
async fn start_creates_copies_starts_and_reports_logs_when_not_ready() {
    let (log, program) = fake_docker("start", "127.0.0.1:1\n", false);
    let net = Network::create_with("start", &args(&program))
        .await
        .unwrap();
    let mut s = mock_tpuf();
    s.files = vec![("/etc/a".into(), b"x".to_vec())];
    s.ready_within = Duration::ZERO;
    let err = start(s, &net).await.unwrap_err();
    assert!(
        err.contains("not ready") && err.ends_with("--- logs ---\nthe logs\n"),
        "{err}"
    );
    drop(net);
    assert_eq!(
        calls(&log),
        [
            "network create",
            "create --name",
            "cp",
            "start cid",
            "port cid",
            "logs cid",
            "rm -f",
            "network rm",
            "volume ls"
        ]
    );
}

#[tokio::test]
async fn start_names_the_image_build_when_create_fails() {
    let (_, program) = fake_docker("create", "", true);
    let net = Network::create_with("create", &args(&program))
        .await
        .unwrap();
    let err = start(mock_tpuf(), &net).await.unwrap_err();
    assert!(
        err.starts_with("docker create: no such image; is the image built?"),
        "{err}"
    );
}

#[tokio::test]
async fn a_running_container_reports_its_addresses() {
    let (_, program) = fake_docker("addr", "127.0.0.1:4242\n", false);
    let r = Running {
        service: mock_tpuf(),
        host: "n-mock".into(),
        id: "cid".into(),
        network: "n".into(),
        program,
    };
    assert_eq!(r.internal_addr(), "n-mock:8080");
    assert_eq!(r.url().await.unwrap(), "http://127.0.0.1:4242");
    assert_eq!(r.logs().await.unwrap(), "the logs\n");
    let (_, unpublished) = fake_docker("addr", "", false);
    let r = Running {
        service: mock_tpuf(),
        host: "n-mock".into(),
        id: "cid".into(),
        network: "n".into(),
        program: unpublished,
    };
    let err = r.url_on(9).await.unwrap_err();
    assert!(err.starts_with("n-mock: port 9"), "{err}");
}

#[tokio::test]
async fn a_missing_docker_fails_with_its_name() {
    let err = Network::create_with("missing", &["/nonexistent/docker"])
        .await
        .unwrap_err();
    assert!(err.starts_with("docker: "), "{err}");
    assert!(Network::create_with("missing", &["false"]).await.is_err());
}

/// Port 1 refuses at once, so the second start fails readiness at once.
#[tokio::test]
async fn a_running_container_can_be_killed_cut_off_and_started_again() {
    let (log, program) = fake_docker("ctl", "127.0.0.1:1\n", false);
    let mut service = mock_tpuf();
    service.ready_within = Duration::ZERO;
    let r = Running {
        service,
        host: "n-mock".into(),
        id: "cid".into(),
        network: "n".into(),
        program,
    };
    assert_eq!(r.exec(&["rpk", "version"]).await.unwrap(), "");
    r.kill().await.unwrap();
    r.disconnect().await.unwrap();
    r.reconnect().await.unwrap();
    let err = r.restart().await.unwrap_err();
    assert!(err.contains("not ready"), "{err}");
    let all = std::fs::read_to_string(&log).unwrap();
    for want in [
        "exec cid rpk version",
        "kill cid",
        "network disconnect n cid",
        "network connect n cid",
        "start cid",
    ] {
        assert!(all.contains(want), "{want}: {all}");
    }
}

/// A job is created without published ports, runs to its exit and reports
/// its status and logs.
#[tokio::test]
async fn a_job_runs_once_and_reports_its_exit_status() {
    let (log, program) = fake_docker("job", "", false);
    let net = Network::create_with("job", &args(&program)).await.unwrap();
    let job = crate::services::replay("{}");
    assert!(!create_args(&job, "n").iter().any(|a| a == "-p"));
    let r = create(job, &net).await.unwrap();
    let (code, logs) = r.run_once(Duration::from_secs(5)).await.unwrap();
    assert_eq!((code, logs.as_str()), (3, "the logs\n"));
    assert!(
        r.read_file("/etc/tpx/report.jsonl").await.is_err(),
        "the fake copies nothing"
    );
    drop(r);
    drop(net);
    let all = calls(&log);
    for want in ["create --name", "cp", "start cid", "wait cid", "logs cid"] {
        assert!(all.iter().any(|c| c == want), "{want}: {all:?}");
    }
}
