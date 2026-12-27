//! 이 프로세스의 CPU 사용률과 메모리 읽기.

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

/// 잰 값의 평균. 한 번도 재지 못했으면 NaN (0%로 보이지 않게).
pub fn average(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        f32::NAN
    } else {
        samples.iter().sum::<f32>() / samples.len() as f32
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn average_of_nothing_is_not_zero() {
        assert!(average(&[]).is_nan());
        assert_eq!(average(&[1.0, 2.0, 6.0]), 3.0);
    }

    #[test]
    fn reads_this_process_in_megabytes() {
        // 다 써 본 메모리만 세므로 64MB를 채워 둔다
        let block = std::hint::black_box(vec![1u8; 64 << 20]);
        let (cpu, mb) = ProcessProbe::new().sample().unwrap();
        assert!(cpu >= 0.0);
        assert!((64.0..4096.0).contains(&mb), "{mb}MB");
        drop(block);
    }
}
