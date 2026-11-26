//! The binary's command line and the filter config it reads.
//!
//! The filter config is the module's own JSON (`tpx_filter::FilterConfig`),
//! read from a file rather than from Envoy's `filter_config`, so one
//! config serves either backend. Its `runtime_threads` sizes only the
//! module's resolve runtime; here one runtime runs every stream, so
//! `--threads` sizes it, by default to every CPU the process may use.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use tpx_core::SecretString;
use tpx_filter::FilterConfig;

/// The usage line.
pub const USAGE: &str = "usage: tpx-extproc [--config FILE] [--socket PATH] [--socket-mode OCTAL] [--metrics-addr HOST:PORT] [--threads N] [--bridge HOST:PORT]";

/// Where the service listens unless told otherwise, beside the resolver.
pub const DEFAULT_SOCKET: &str = "/run/tpx/extproc.sock";
/// The socket's permissions unless told otherwise: owner and group, so
/// an Envoy of another user (uid 101 in the stock image) needs the group.
pub const DEFAULT_SOCKET_MODE: u32 = 0o660;
/// The metrics side port unless told otherwise.
pub const DEFAULT_METRICS_ADDR: &str = "0.0.0.0:9902";

/// The parsed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Args {
    /// The filter config file; `None` means every default.
    pub config: Option<PathBuf>,
    /// The Unix socket Envoy's ext_proc filter connects to.
    pub socket: PathBuf,
    /// The socket's permission bits, set after it is bound.
    pub socket_mode: u32,
    /// Where `GET /metrics` is answered.
    pub metrics_addr: String,
    /// Runtime worker threads; `None` means one per available CPU.
    pub threads: Option<usize>,
    /// The capture bridge's capture stream port, which a config with a
    /// `capture` block needs (ADR 0037).
    pub bridge: Option<String>,
}

impl Args {
    /// The runtime's worker threads: `--threads`, or one per CPU the
    /// process may use (`available`, the OS's answer, when it has one).
    #[must_use]
    pub fn worker_threads(&self, available: Option<usize>) -> usize {
        self.threads.or(available).unwrap_or(1)
    }
}

impl Args {
    /// Parse `args` (without the program name).
    ///
    /// # Errors
    ///
    /// An unknown flag, a flag without its value, or `--help`; the message
    /// holds the usage line.
    pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Self, String> {
        let mut out = Self {
            config: None,
            socket: DEFAULT_SOCKET.into(),
            socket_mode: DEFAULT_SOCKET_MODE,
            metrics_addr: DEFAULT_METRICS_ADDR.into(),
            threads: None,
            bridge: None,
        };
        let mut args = args.into_iter();
        while let Some(flag) = args.next() {
            let mut value = || {
                args.next()
                    .ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))
            };
            match flag.as_str() {
                "--config" => out.config = Some(value()?.into()),
                "--socket" => out.socket = value()?.into(),
                "--socket-mode" => {
                    let v = value()?;
                    match u32::from_str_radix(&v, 8) {
                        Ok(m) if m <= 0o777 => out.socket_mode = m,
                        _ => {
                            return Err(format!("--socket-mode {v}: octal, at most 0777\n{USAGE}"));
                        }
                    }
                }
                "--metrics-addr" => out.metrics_addr = value()?,
                "--bridge" => out.bridge = Some(value()?),
                "--threads" => {
                    let v = value()?;
                    match v.parse::<usize>() {
                        Ok(n) if n > 0 => out.threads = Some(n),
                        _ => return Err(format!("--threads {v:?}: a count above 0\n{USAGE}")), // not-a-proto: an argument
                    }
                }
                _ => return Err(format!("unknown argument {flag:?}\n{USAGE}")), // not-a-proto: an argument
            }
        }
        Ok(out)
    }
}

/// Read and check the filter config at `path`, or every default. A
/// `capture` block needs `bridge`, the address the service streams
/// captured requests to, since it has no Envoy cluster of its own: the
/// block's `cluster` names it as the capture streams' authority only.
///
/// # Errors
///
/// The file cannot be read or does not parse, or it captures with no
/// bridge.
pub fn read_config(path: Option<&Path>, bridge: Option<&str>) -> Result<FilterConfig, String> {
    let bytes = match path {
        Some(p) => std::fs::read(p).map_err(|e| format!("cannot read {}: {e}", p.display()))?,
        None => Vec::new(),
    };
    let config = FilterConfig::parse(&bytes).map_err(|e| e.to_string())?;
    if config.capture.is_some() && bridge.is_none() {
        return Err(format!(
            "filter config: capture needs --bridge HOST:PORT\n{USAGE}"
        ));
    }
    Ok(config)
}

/// Read each `secret_ref`'s key file, as the module does. The error names
/// the ref and the path, never the contents.
///
/// # Errors
///
/// A file that cannot be read, is not UTF-8, or holds only whitespace.
pub fn read_credentials(config: &FilterConfig) -> Result<HashMap<String, SecretString>, String> {
    let mut keys = HashMap::with_capacity(config.credential_files.len());
    for (name, path) in &config.credential_files {
        let bytes = std::fs::read(path)
            .map_err(|e| format!("credential_files[{name}]: cannot read {path}: {e}"))?;
        let key = SecretString::from_utf8(bytes)
            .map_err(|_| format!("credential_files[{name}]: not UTF-8"))?;
        // A mounted secret often ends in a newline.
        let key = SecretString::from(key.expose().trim().to_owned());
        if key.is_empty() {
            return Err(format!("credential_files[{name}]: empty"));
        }
        keys.insert(name.clone(), key);
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn holds(s: &SecretString, want: &str) -> bool {
        s.expose() == want
    }

    fn args(a: &[&str]) -> Result<Args, String> {
        Args::parse(a.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn defaults_and_flags_parse() {
        let a = args(&[]).unwrap();
        assert_eq!(a.socket, Path::new(DEFAULT_SOCKET));
        assert_eq!(a.metrics_addr, DEFAULT_METRICS_ADDR);
        assert_eq!(a.config, None);
        let a = args(&[
            "--config",
            "/c.json",
            "--socket",
            "/s",
            "--metrics-addr",
            "127.0.0.1:1",
        ])
        .unwrap();
        assert_eq!(a.config.as_deref(), Some(Path::new("/c.json")));
        assert_eq!(a.socket, Path::new("/s"));
        assert_eq!(a.metrics_addr, "127.0.0.1:1");
        assert_eq!(a.socket_mode, DEFAULT_SOCKET_MODE);
        assert_eq!(a.bridge, None);
        let b = args(&["--bridge", "bridge:9090"]).unwrap().bridge;
        assert_eq!(b.as_deref(), Some("bridge:9090"));
        assert_eq!(args(&["--socket-mode", "0666"]).unwrap().socket_mode, 0o666);
        for bad in ["9", "1000", "rw"] {
            let e = args(&["--socket-mode", bad]).unwrap_err();
            assert!(e.contains("octal"), "{e}");
        }
    }

    #[test]
    fn bad_arguments_name_themselves_and_show_usage() {
        let e = args(&["--nope"]).unwrap_err();
        assert!(e.contains("--nope") && e.contains("usage"), "{e}");
        let e = args(&["--socket"]).unwrap_err();
        assert!(e.contains("needs a value") && e.contains("usage"), "{e}");
        for bad in ["0", "many"] {
            let e = args(&["--threads", bad]).unwrap_err();
            assert!(e.contains("above 0"), "{e}");
        }
    }

    #[test]
    fn threads_default_to_every_available_cpu() {
        let a = args(&[]).unwrap();
        assert_eq!((a.worker_threads(Some(4)), a.worker_threads(None)), (4, 1));
        let a = args(&["--threads", "2"]).unwrap();
        assert_eq!(a.worker_threads(Some(4)), 2);
    }

    #[test]
    fn the_config_file_is_the_filter_config() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("c.json");
        std::fs::write(&p, br#"{"decision_header":true}"#).unwrap();
        assert!(read_config(Some(&p), None).unwrap().decision_header);
        assert_eq!(read_config(None, None).unwrap(), FilterConfig::default());
        std::fs::write(&p, br#"{"nope":1}"#).unwrap();
        assert!(
            read_config(Some(&p), None)
                .unwrap_err()
                .contains("unknown field")
        );
        // P17-AC5: a capture block is taken, given the bridge to stream to.
        std::fs::write(&p, br#"{"capture":{}}"#).unwrap();
        assert!(
            read_config(Some(&p), None)
                .unwrap_err()
                .contains("--bridge")
        );
        let c = read_config(Some(&p), Some("bridge:9090")).unwrap();
        assert!(c.capture.is_some());
        let missing = dir.path().join("missing.json");
        assert!(
            read_config(Some(&missing), None)
                .unwrap_err()
                .contains("cannot read")
        );
    }

    #[test]
    fn credentials_are_trimmed_and_bad_files_name_the_ref_not_the_key() {
        let dir = tempfile::tempdir().unwrap();
        let good = dir.path().join("good");
        std::fs::write(&good, b"tpuf-value\n").unwrap();
        let mut c = FilterConfig::default();
        c.credential_files
            .insert("r".into(), good.display().to_string());
        let keys = read_credentials(&c).unwrap();
        assert!(holds(&keys["r"], "tpuf-value"), "trimmed on read");
        for (bytes, want) in [(&b" \n"[..], "empty"), (&[0xff_u8][..], "not UTF-8")] {
            std::fs::write(&good, bytes).unwrap();
            let e = read_credentials(&c).unwrap_err();
            assert!(e.contains("credential_files[r]") && e.contains(want), "{e}");
        }
        c.credential_files
            .insert("r".into(), "/nope/missing".into());
        assert!(
            read_credentials(&c)
                .unwrap_err()
                .contains("cannot read /nope/missing")
        );
    }
}
