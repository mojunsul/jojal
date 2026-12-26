//! 이 프로세스의 CPU 사용률과 메모리 읽기.

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

pub struct ProcessProbe {
    system: Option<System>,
    pid: Option<Pid>,
}

impl ProcessProbe {
    pub fn new() -> Self {
        let mut probe = Self {
            system: System::new().ok(),
            pid: sysinfo::get_current_pid().ok(),
        };
        // CPU 사용률은 두 번 읽은 차이로 계산하므로 한 번 미리 읽어 둔다.
        probe.sample();
        probe
    }

    /// (CPU %, 실제 메모리 MB). 코어 하나를 다 쓰면 100%. 읽을 수 없으면 `None`.
    pub fn sample(&mut self) -> Option<(f32, f32)> {
        let pid = self.pid?;
        let system = self.system.as_mut()?;
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing().with_cpu().with_memory(),
        );
        let p = system.process(pid)?;
        Some((p.cpu_usage(), p.memory() as f32 / (1024.0 * 1024.0)))
    }
}
