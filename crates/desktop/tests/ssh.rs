//! End-to-end remote mode over real SSH, against the cluster-like local
//! server from `scripts/dev/local-sshd.sh` (key + keyboard-interactive
//! second factor, fake `srun`, chatty login shell).
//!
//! Opt-in: `FIRSTLOOK_SSH_TEST=1 FIRSTLOOK_SSH_DIR=/tmp/firstlook-sshd cargo test -p firstlook --test ssh`

use firstlook_core::tiles::{PlaneKey, TileKey};
use firstlook_core::{CancelToken, DataSource};
use firstlook_remote::RemoteHost;
use firstlook_remote::launch::{self, LaunchMode, LaunchOptions, SlurmStatus};
use firstlook_remote::ssh::client::{PromptRequest, Prompter, SshConnection};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Default)]
struct Answers {
    asked: Mutex<Vec<PromptRequest>>,
}

impl Prompter for Answers {
    fn ask(&self, req: PromptRequest) -> Option<Vec<String>> {
        self.asked.lock().unwrap().push(req.clone());
        match req {
            PromptRequest::HostKey { .. } => Some(vec!["yes".into()]),
            PromptRequest::Interactive { prompts, .. } => {
                Some(prompts.iter().map(|_| "duo-stand-in".to_string()).collect())
            }
            _ => None,
        }
    }
    fn status(&self, msg: &str) {
        eprintln!("status: {msg}");
    }
}

#[test]
fn remote_mode_over_ssh() {
    if std::env::var("FIRSTLOOK_SSH_TEST").is_err() {
        eprintln!("skipping: set FIRSTLOOK_SSH_TEST=1 and start scripts/dev/local-sshd.sh");
        return;
    }
    let dir = std::env::var("FIRSTLOOK_SSH_DIR").unwrap_or_else(|_| "/tmp/firstlook-sshd".into());
    // A private HOME whose ~/.ssh/config points at the test server.
    let home = std::env::temp_dir().join(format!("fl-home-{}", std::process::id()));
    std::fs::create_dir_all(home.join(".ssh")).unwrap();
    std::fs::copy(format!("{dir}/config"), home.join(".ssh/config")).unwrap();
    // SAFETY: single-threaded test setup before any other thread reads HOME.
    unsafe { std::env::set_var("HOME", &home) };
    unsafe { std::env::remove_var("SSH_AUTH_SOCK") };

    let answers = Arc::new(Answers::default());
    let ssh =
        SshConnection::connect("testcluster", answers.clone()).expect("connect + authenticate");
    {
        let asked = answers.asked.lock().unwrap();
        assert!(
            matches!(asked[0], PromptRequest::HostKey { .. }),
            "{asked:?}"
        );
        assert!(
            asked
                .iter()
                .any(|a| matches!(a, PromptRequest::Interactive { .. })),
            "second factor asked: {asked:?}"
        );
    }
    // Agent install: probe, upload, probe again.
    let _ = ssh.run(
        "rm -f ~/.local/bin/firstlook",
        None,
        Duration::from_secs(10),
    );
    let p = launch::probe(&ssh, launch::DEFAULT_AGENT_PATH).unwrap();
    assert_eq!(p.arch, "x86_64");
    assert!(p.version.is_none() && p.has_slurm);
    let bin = std::fs::read(env!("CARGO_BIN_EXE_firstlook")).unwrap();
    let steps = Mutex::new(Vec::new());
    launch::upload(&ssh, &bin, launch::DEFAULT_AGENT_PATH, &|f| {
        steps.lock().unwrap().push(f)
    })
    .unwrap();
    // Progress follows what SSH sent: it climbs from 0 to 1 (not straight
    // to 1 while the bytes are only queued).
    let steps = steps.into_inner().unwrap();
    assert!(steps.windows(2).all(|w| w[0] <= w[1]), "{steps:?}");
    assert_eq!(steps.last(), Some(&1.0));
    let partway = steps.iter().filter(|f| **f > 0.05 && **f < 0.95).count();
    assert!(partway >= 3, "progress jumped: {steps:?}");
    assert!(
        launch::probe(&ssh, launch::DEFAULT_AGENT_PATH)
            .unwrap()
            .up_to_date()
    );

    // Launch through (fake) Slurm, watching its messages.
    let seen = Mutex::new(Vec::new());
    let opts = LaunchOptions {
        mode: LaunchMode::Srun(Default::default()),
        ..Default::default()
    };
    let l = launch::start(&ssh, &opts, Duration::from_secs(60), &|s| {
        seen.lock().unwrap().push(s)
    })
    .expect("agent starts");
    let seen = seen.into_inner().unwrap();
    assert!(
        seen.iter()
            .any(|s| matches!(s, SlurmStatus::Queued { job, .. } if job == "4242")),
        "{seen:?}"
    );
    assert_eq!(l.session.info.slurm_job.as_deref(), Some("4242"));

    // Data.
    let host = RemoteHost::new("testcluster");
    host.set_session(l.session.clone());
    // The remote user must be able to read the files (CI copies them to /tmp).
    let data = match std::env::var("FIRSTLOOK_SSH_DATA") {
        Ok(d) => std::path::PathBuf::from(d),
        Err(_) => std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/data")
            .canonicalize()
            .unwrap(),
    };
    let (_, entries) = host.list_dir(&data.to_string_lossy()).unwrap();
    assert!(entries.iter().any(|e| e.name == "cf_basic.nc"));
    let src = host
        .open(&format!("{}/cf_basic.nc", data.display()))
        .unwrap();
    let var = src.metadata().variable("/sst").unwrap().clone();
    let key = TileKey {
        plane: PlaneKey {
            source: src.uid(),
            var: "/sst".into(),
            x_dim: 2,
            y_dim: 1,
            fixed: vec![2, 0, 0],
        },
        level: 0,
        tx: 0,
        ty: 0,
    };
    let t = src
        .server_ops()
        .unwrap()
        .tile(&var, &key, &CancelToken::new())
        .unwrap();
    assert!((t.data[5 * 36 + 7] - (2.0 + 0.5 + 0.07)).abs() < 1e-3);
    assert!(l.session.ping().is_ok());
    let _ = std::fs::remove_dir_all(home);
}
