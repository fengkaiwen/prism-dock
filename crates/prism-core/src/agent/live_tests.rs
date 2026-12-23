//! Live SSH checks for `run_remote` (ignored by default).
//! Run: `PRISMDOCK_LIVE_ALIAS=aliyun-new cargo test --release live_exec -- --ignored --nocapture`

use super::exec::run_remote;
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Returns the full link (target + jump sessions) so jump hosts stay alive; derefs to the handle.
async fn session() -> Option<crate::ssh_worker::SshLink> {
    let alias = std::env::var("PRISMDOCK_LIVE_ALIAS").ok()?;
    let cfg = crate::ssh_config::discover_servers_from_default()
        .into_iter()
        .find(|s| s.alias == alias)?;
    crate::ssh_worker::connect_and_authenticate(&cfg).await.ok()
}

#[tokio::test]
#[ignore]
async fn live_exec_output_timeout_cancel() {
    let Some(h) = session().await else {
        eprintln!("PRISMDOCK_LIVE_ALIAS not set / unreachable; skipped");
        return;
    };
    let (_tx, rx) = watch::channel(false);

    let out = run_remote(&h, "echo \"it's ok\"; echo err >&2; exit 3", 20, rx.clone()).await.unwrap();
    assert!(out.wrapped, "{out:?}");
    assert_eq!(out.stdout.trim(), "it's ok");
    assert_eq!(out.stderr.trim(), "err");
    assert_eq!(out.exit_code, Some(3));

    let t = Instant::now();
    let out = run_remote(&h, "sleep 30; echo never", 2, rx.clone()).await.unwrap();
    assert!(out.timed_out, "{out:?}");
    assert!(t.elapsed() < Duration::from_secs(15));
    assert!(!out.stdout.contains("never"));

    let (ctx, crx) = watch::channel(false);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let _ = ctx.send(true);
    });
    let t = Instant::now();
    let out = run_remote(&h, "sleep 41; echo never", 60, crx).await.unwrap();
    assert!(out.cancelled, "{out:?}");
    assert!(t.elapsed() < Duration::from_secs(12));

    tokio::time::sleep(Duration::from_secs(3)).await;
    let (_t2, r2) = watch::channel(false);
    let left = run_remote(&h, "ps -eo args | grep -c '^sleep 41$' || true", 10, r2).await.unwrap();
    assert_eq!(left.stdout.trim(), "0", "leftover remote sleep process");
}
