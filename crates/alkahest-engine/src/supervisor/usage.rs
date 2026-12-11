//! Per-engine resource sampling for metrics (`alkahest ps`, the admin API, the desktop app).

use serde::Serialize;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

/// Resource use of one engine process tree.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct ResourceUsage {
    /// Resident memory of the engine and its descendants, in bytes. Includes file-backed
    /// pages (mmapped weights), which the kernel can drop under pressure.
    pub rss_bytes: u64,
    /// Memory the tree really commits: anonymous plus shared-memory resident pages
    /// (`RssAnon + RssShmem` on Linux). Mmapped model files are page cache, not committed
    /// memory, so they are left out (ALK-US-0166). Where the split is not available without
    /// unsafe FFI (macOS, Windows) this equals [`Self::rss_bytes`].
    pub private_bytes: u64,
    /// CPU use summed over the tree, in percent of one core (`0.0` on the first sample,
    /// because CPU use is a difference between two samples).
    pub cpu_percent: f32,
    /// Processes in the tree.
    pub processes: usize,
}

/// Samples process trees. Keep one per scheduler and reuse it: CPU use needs the previous
/// sample, and refreshing the process table is the expensive part.
#[derive(Debug, Default)]
pub struct ResourceSampler {
    system: System,
}

impl ResourceSampler {
    /// A sampler with an empty process table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Refreshes the process table once; call before a batch of [`Self::usage`] calls.
    pub fn refresh(&mut self) {
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_memory().with_cpu(),
        );
    }

    /// Usage of the tree rooted at `pid` as of the last [`Self::refresh`]; `None` when the
    /// process is gone.
    pub fn usage(&self, pid: u32) -> Option<ResourceUsage> {
        let root = Pid::from_u32(pid);
        let procs = self.system.processes();
        let first = procs.get(&root)?;
        let mut total = ResourceUsage {
            rss_bytes: first.memory(),
            private_bytes: private_memory(pid).unwrap_or(first.memory()),
            cpu_percent: first.cpu_usage(),
            processes: 1,
        };
        // Breadth-first over children: the table has parent links only.
        let mut frontier = vec![root];
        while let Some(parent) = frontier.pop() {
            for (child_pid, p) in procs {
                // Threads show up as tasks of their process on Linux, not as children here.
                if p.parent() == Some(parent) && p.thread_kind().is_none() {
                    total.rss_bytes += p.memory();
                    total.private_bytes += private_memory(child_pid.as_u32()).unwrap_or(p.memory());
                    total.cpu_percent += p.cpu_usage();
                    total.processes += 1;
                    frontier.push(*child_pid);
                }
            }
        }
        Some(total)
    }

    /// Refreshes and samples one tree.
    pub fn sample(&mut self, pid: u32) -> Option<ResourceUsage> {
        self.refresh();
        self.usage(pid)
    }
}

/// Anonymous plus shared-memory resident bytes of one process (`RssAnon + RssShmem` from
/// `/proc/<pid>/status`); `None` when the file cannot be read or lacks the fields (the caller
/// falls back to the full RSS).
#[cfg(target_os = "linux")]
fn private_memory(pid: u32) -> Option<u64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    parse_private_memory(&status)
}

/// Without a safe way to read the private footprint, other platforms report the full RSS.
#[cfg(not(target_os = "linux"))]
fn private_memory(_pid: u32) -> Option<u64> {
    None
}

/// Sums the `RssAnon` and `RssShmem` lines (values in kB) of a `/proc/<pid>/status` text.
/// Both must be present: a kernel without the split (before Linux 4.5) yields `None`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_private_memory(status: &str) -> Option<u64> {
    let field = |name: &str| {
        status.lines().find_map(|l| {
            let rest = l.strip_prefix(name)?.strip_prefix(':')?;
            rest.split_whitespace().next()?.parse::<u64>().ok()
        })
    };
    Some((field("RssAnon")? + field("RssShmem")?) * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_the_current_process() {
        let mut s = ResourceSampler::new();
        let u = s.sample(std::process::id()).unwrap();
        assert!(u.rss_bytes > 0);
        assert!(u.processes >= 1);
        assert!(s.usage(u32::MAX - 7).is_none());
        assert!(u.private_bytes > 0);
        assert!(u.private_bytes <= u.rss_bytes + 1024 * 1024);
    }

    #[test]
    fn private_memory_is_anonymous_plus_shmem() {
        let status = "Name:\tlamq\nVmRSS:\t13647712 kB\nRssAnon:\t 1747460 kB\n\
                      RssFile:\t11825684 kB\nRssShmem:\t   74568 kB\n";
        assert_eq!(
            parse_private_memory(status),
            Some((1_747_460 + 74_568) * 1024)
        );
        assert_eq!(parse_private_memory("VmRSS:\t10 kB\n"), None);
    }

    /// A touched file mapping grows `VmRSS` but not the private measurement: the scheduler
    /// must not charge mmapped weights as committed RAM (ALK-US-0166). The mapping is made by
    /// a `python3` child (mapping memory from Rust needs unsafe code); skipped without one.
    #[cfg(target_os = "linux")]
    #[test]
    fn mapped_files_do_not_count_as_private_memory() {
        use std::io::{BufRead, BufReader, Write};
        const SIZE: u64 = 64 * 1024 * 1024;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("weights.bin");
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(&vec![7u8; SIZE as usize]).unwrap();
        drop(f);
        let script = "import mmap,sys\n\
                      f=open(sys.argv[1],'rb')\n\
                      m=mmap.mmap(f.fileno(),0,access=mmap.ACCESS_READ)\n\
                      s=sum(m[i] for i in range(0,len(m),4096))\n\
                      print('ready',s,flush=True)\n\
                      sys.stdin.read()\n";
        let Ok(mut child) = std::process::Command::new("python3")
            .args(["-I", "-c", script])
            .arg(&path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
        else {
            eprintln!("python3 not available; skipping");
            return;
        };
        let mut line = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert!(line.starts_with("ready"), "child said {line:?}");
        let u = ResourceSampler::new().sample(child.id()).unwrap();
        drop(child.stdin.take());
        let _ = child.wait();
        assert!(u.rss_bytes >= SIZE, "mapping not resident: {u:?}");
        assert!(
            u.private_bytes + SIZE / 2 <= u.rss_bytes,
            "mapped file counted as private memory: {u:?}"
        );
    }
}
