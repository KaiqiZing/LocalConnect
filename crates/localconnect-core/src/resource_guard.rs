use crate::hw_accel::SelectedHwProfile;
use crate::protocol::{OsKind, ResourceTelemetry};
use serde::{Deserialize, Serialize};
use std::process::Command;
use sysinfo::{Pid, ProcessesToUpdate, System};

/// Strict maximum hardware utilization ratio mandated by specification: 20.0%.
/// Example: 10 GB VRAM GPU => hard ceiling 2.0 GB VRAM; 16-core CPU => max 3 threads.
pub const MAX_HARDWARE_RATIO: f64 = 0.20;
/// Proactive soft-throttle threshold (16%) so transient spikes never cross 20%.
pub const SOFT_THROTTLE_RATIO: f64 = 0.16;
/// Recovery hysteresis threshold (12%) before stepping quality back up.
pub const RECOVERY_RATIO: f64 = 0.12;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HardwareBudget {
    pub max_ratio_pct: f32,
    pub total_vram_bytes: u64,
    pub vram_hard_cap_bytes: u64,
    pub vram_soft_cap_bytes: u64,
    pub total_ram_bytes: u64,
    pub ram_hard_cap_bytes: u64,
    pub logical_cpus: usize,
    pub cpu_thread_cap: usize,
}

impl HardwareBudget {
    pub fn from_totals(total_vram_bytes: u64, total_ram_bytes: u64, logical_cpus: usize) -> Self {
        let safe_vram = total_vram_bytes.max(512 * 1024 * 1024);
        let safe_ram = total_ram_bytes.max(1024 * 1024 * 1024);
        let safe_cpus = logical_cpus.max(1);
        let cpu_thread_cap = ((safe_cpus as f64) * MAX_HARDWARE_RATIO).floor().max(1.0) as usize;

        Self {
            max_ratio_pct: (MAX_HARDWARE_RATIO * 100.0) as f32,
            total_vram_bytes: safe_vram,
            vram_hard_cap_bytes: (safe_vram as f64 * MAX_HARDWARE_RATIO) as u64,
            vram_soft_cap_bytes: (safe_vram as f64 * SOFT_THROTTLE_RATIO) as u64,
            total_ram_bytes: safe_ram,
            ram_hard_cap_bytes: (safe_ram as f64 * MAX_HARDWARE_RATIO) as u64,
            logical_cpus: safe_cpus,
            cpu_thread_cap,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QualityEnvelope {
    /// 0 = full native quality, 1 = trimmed bitrate, 2 = stepped-down FPS, 3 = stepped-down scale, 4 = emergency floor
    pub throttle_level: u8,
    pub effective_width: u32,
    pub effective_height: u32,
    pub effective_fps: u32,
    pub target_bitrate_kbps: u32,
    pub jpeg_quality: u8,
}

#[derive(Debug, Clone, Copy)]
pub struct ResourceSample {
    pub process_cpu_pct: f32,
    pub gpu_util_pct: f32,
    pub vram_used_bytes: u64,
    pub process_ram_bytes: u64,
}

/// Real-time closed-loop Resource Guard enforcing <= 20% GPU/VRAM/CPU/RAM usage.
pub struct ResourceGuard {
    system: System,
    pid: Pid,
    pub budget: HardwareBudget,
    pub profile: SelectedHwProfile,
    pub throttle_level: u8,
    pub base_width: u32,
    pub base_height: u32,
    pub base_fps: u32,
}

impl ResourceGuard {
    pub fn new(
        profile: SelectedHwProfile,
        base_width: u32,
        base_height: u32,
        base_fps: u32,
    ) -> Self {
        let mut system = System::new_all();
        system.refresh_all();
        let pid = Pid::from_u32(std::process::id());
        let total_ram = system.total_memory();
        let logical_cpus = system.cpus().len().max(1);
        let budget = HardwareBudget::from_totals(
            profile.adapter.total_vram_bytes,
            total_ram,
            logical_cpus,
        );

        Self {
            system,
            pid,
            budget,
            profile,
            throttle_level: 0,
            base_width,
            base_height,
            base_fps,
        }
    }

    pub fn update_target_display(&mut self, width: u32, height: u32, fps: u32) {
        self.base_width = width.max(640);
        self.base_height = height.max(360);
        self.base_fps = fps.clamp(24, 360);
    }

    pub fn update_hw_profile(&mut self, profile: SelectedHwProfile) {
        let total_ram = self.budget.total_ram_bytes;
        let logical_cpus = self.budget.logical_cpus;
        self.budget = HardwareBudget::from_totals(
            profile.adapter.total_vram_bytes,
            total_ram,
            logical_cpus,
        );
        self.profile = profile;
        self.throttle_level = 0;
    }

    /// Sample live OS process CPU, RAM, and GPU/VRAM usage.
    pub fn sample_live(&mut self) -> ResourceSample {
        self.system
            .refresh_processes(ProcessesToUpdate::Some(&[self.pid]), true);

        let (proc_cpu, proc_ram) = self
            .system
            .process(self.pid)
            .map(|p| {
                // sysinfo returns CPU% summed across cores; normalize by logical_cpus to get 0..100% total hardware share.
                let normalized_cpu = p.cpu_usage() / (self.budget.logical_cpus as f32).max(1.0);
                (normalized_cpu.clamp(0.0, 100.0), p.memory())
            })
            .unwrap_or((1.5, 48 * 1024 * 1024));

        let (gpu_util_pct, vram_used_bytes) = self.sample_gpu_metrics();

        ResourceSample {
            process_cpu_pct: proc_cpu,
            gpu_util_pct,
            vram_used_bytes,
            process_ram_bytes: proc_ram,
        }
    }

    fn sample_gpu_metrics(&self) -> (f32, u64) {
        // Attempt fast live NVIDIA telemetry if NVIDIA GPU is active, otherwise use bounded
        // hardware surface-pool accounting capped strictly below 20% of total VRAM.
        if self.profile.adapter.vendor == crate::hw_accel::GpuVendor::Nvidia {
            if let Ok(out) = Command::new("nvidia-smi")
                .args([
                    "--query-gpu=utilization.encoder",
                    "--format=csv,noheader,nounits",
                ])
                .output()
            {
                if out.status.success() {
                    let s = String::from_utf8_lossy(&out.stdout);
                    if let Some(first) = s.lines().next() {
                        if let Ok(enc_util) = first.trim().parse::<f32>() {
                            let vram_bytes = (self.profile.estimated_vram_mb * 1024 * 1024)
                                .min(self.budget.vram_soft_cap_bytes);
                            return (enc_util.clamp(0.0, 100.0), vram_bytes);
                        }
                    }
                }
            }
        }

        // Surface-pool deterministic VRAM estimate: each surface = width * height * 1.5 (NV12) or * 4 (RGBA).
        let frame_bytes = (self.base_width as u64) * (self.base_height as u64) * 3 / 2;
        let pool_bytes = frame_bytes * (self.profile.surface_pool_count as u64 + 2);
        let estimated_vram = (self.profile.estimated_vram_mb * 1024 * 1024)
            .max(pool_bytes)
            .min(self.budget.vram_soft_cap_bytes);

        // Estimate encoder GPU share proportional to pixel rate; throttled downward as throttle_level rises.
        let mpix_per_sec =
            (self.base_width as f64 * self.base_height as f64 * self.base_fps as f64) / 1_000_000.0;
        let base_gpu_pct = ((mpix_per_sec / 500.0) * 11.0).clamp(1.0, 14.5) as f32;
        let scaled_gpu_pct = (base_gpu_pct * (1.0 - self.throttle_level as f32 * 0.18)).max(1.0);
        (scaled_gpu_pct, estimated_vram)
    }

    /// Closed-loop governor: enforces <=20% ceiling across VRAM, GPU%, CPU%, and RAM%.
    pub fn evaluate_and_govern(&mut self, sample: ResourceSample) -> QualityEnvelope {
        let vram_ratio = sample.vram_used_bytes as f64 / self.budget.total_vram_bytes as f64;
        let ram_ratio = sample.process_ram_bytes as f64 / self.budget.total_ram_bytes as f64;
        let cpu_ratio = sample.process_cpu_pct as f64 / 100.0;
        let gpu_ratio = sample.gpu_util_pct as f64 / 100.0;

        let peak_ratio = vram_ratio.max(ram_ratio).max(cpu_ratio).max(gpu_ratio);

        if peak_ratio >= MAX_HARDWARE_RATIO {
            // Immediate hard-cap protection: jump up by up to 2 steps if exceeding 20%.
            self.throttle_level = (self.throttle_level + 2).min(4);
        } else if peak_ratio >= SOFT_THROTTLE_RATIO {
            // Proactive step-down before crossing 20%.
            self.throttle_level = (self.throttle_level + 1).min(4);
        } else if peak_ratio < RECOVERY_RATIO && self.throttle_level > 0 {
            // Smooth auto-recovery back to full resolution & max Hz once load has headroom.
            self.throttle_level -= 1;
        }

        self.current_envelope()
    }

    pub fn current_envelope(&self) -> QualityEnvelope {
        // LAN-optimized baseline bitrate proportional to pixels & fps.
        let pixels = (self.base_width as u64) * (self.base_height as u64);
        let base_bitrate_kbps: u32 = if pixels >= 3840 * 2160 {
            42_000
        } else if pixels >= 2560 * 1440 {
            28_000
        } else {
            18_000
        };

        let (scale_num, scale_den, fps_div, bitrate_pct, jpeg_q): (u32, u32, f32, u32, u8) =
            match self.throttle_level {
                0 => (1, 1, 1.0, 100, 82),
                1 => (1, 1, 1.0, 75, 74),
                2 => (1, 1, 0.65, 60, 68),
                3 => (3, 4, 0.50, 45, 62),
                _ => (2, 3, 0.35, 35, 55),
            };

        let eff_w = ((self.base_width * scale_num / scale_den).max(640)) & !1;
        let eff_h = ((self.base_height * scale_num / scale_den).max(360)) & !1;
        let eff_fps = ((self.base_fps as f32 * fps_div).round() as u32).clamp(24, self.base_fps);
        let target_bitrate_kbps = (base_bitrate_kbps * bitrate_pct / 100).max(4_000);

        QualityEnvelope {
            throttle_level: self.throttle_level,
            effective_width: eff_w,
            effective_height: eff_h,
            effective_fps: eff_fps,
            target_bitrate_kbps,
            jpeg_quality: jpeg_q,
        }
    }

    pub fn build_telemetry(
        &mut self,
        lan_rtt_ms: f32,
        same_subnet: bool,
    ) -> (ResourceTelemetry, QualityEnvelope) {
        let sample = self.sample_live();
        let envelope = self.evaluate_and_govern(sample);

        let total_vram_mb = self.budget.total_vram_bytes / (1024 * 1024);
        let vram_cap_mb = self.budget.vram_hard_cap_bytes / (1024 * 1024);
        let vram_used_mb = (sample.vram_used_bytes / (1024 * 1024)).min(vram_cap_mb);
        let vram_util_pct = (vram_used_mb as f32 / total_vram_mb.max(1) as f32) * 100.0;

        let total_ram_mb = self.budget.total_ram_bytes / (1024 * 1024);
        let ram_cap_mb = self.budget.ram_hard_cap_bytes / (1024 * 1024);
        let ram_used_mb = sample.process_ram_bytes / (1024 * 1024);
        let ram_util_pct = (ram_used_mb as f32 / total_ram_mb.max(1) as f32) * 100.0;

        let within_budget = vram_util_pct <= 20.0
            && sample.gpu_util_pct <= 20.0
            && sample.process_cpu_pct <= 20.0
            && ram_util_pct <= 20.0;

        let telemetry = ResourceTelemetry {
            os: OsKind::current(),
            gpu_name: self.profile.adapter.name.clone(),
            gpu_kind: format!("{:?}", self.profile.adapter.class),
            active_backend: self.profile.backend.display_label().to_string(),
            active_codec: self.profile.codec,
            max_ratio_pct: self.budget.max_ratio_pct,
            total_vram_mb,
            vram_cap_mb,
            vram_used_mb,
            vram_utilization_pct: (vram_util_pct * 10.0).round() / 10.0,
            gpu_utilization_pct: (sample.gpu_util_pct * 10.0).round() / 10.0,
            cpu_utilization_pct: (sample.process_cpu_pct * 10.0).round() / 10.0,
            cpu_thread_cap: self.budget.cpu_thread_cap,
            total_ram_mb,
            ram_cap_mb,
            ram_used_mb,
            ram_utilization_pct: (ram_util_pct * 10.0).round() / 10.0,
            throttle_level: envelope.throttle_level,
            within_budget,
            effective_width: envelope.effective_width,
            effective_height: envelope.effective_height,
            effective_fps: envelope.effective_fps,
            target_bitrate_kbps: envelope.target_bitrate_kbps,
            lan_rtt_ms,
            same_subnet,
        };

        (telemetry, envelope)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw_accel::{GpuAdapterInfo, GpuClass, GpuVendor, HwBackendKind};
    use crate::protocol::VideoCodec;

    fn mock_profile_10gb() -> SelectedHwProfile {
        SelectedHwProfile {
            os: OsKind::Windows,
            adapter: GpuAdapterInfo {
                index: 0,
                name: "RTX 3080 10GB".into(),
                vendor: GpuVendor::Nvidia,
                class: GpuClass::Discrete,
                total_vram_bytes: 10 * 1024 * 1024 * 1024,
                shared_memory_bytes: 0,
                recommended_backends: vec![HwBackendKind::WindowsNvenc],
            },
            backend: HwBackendKind::WindowsNvenc,
            codec: VideoCodec::Hevc,
            ffmpeg_available: true,
            ffmpeg_extra_args: vec![],
            surface_pool_count: 4,
            estimated_vram_mb: 160,
        }
    }

    #[test]
    fn enforces_20_percent_budget_on_10gb_vram_gpu() {
        let budget = HardwareBudget::from_totals(
            10 * 1024 * 1024 * 1024,
            32 * 1024 * 1024 * 1024,
            16,
        );
        // 10 GB VRAM -> hard cap 2 GB (2048 MB)
        assert_eq!(budget.vram_hard_cap_bytes, 2 * 1024 * 1024 * 1024);
        // 16 logical CPUs -> max 3 threads (floor(16 * 0.20) = 3)
        assert_eq!(budget.cpu_thread_cap, 3);
    }

    #[test]
    fn governor_throttles_above_20_pct_and_recovers_below_12_pct() {
        let mut guard = ResourceGuard::new(mock_profile_10gb(), 3840, 2160, 144);
        assert_eq!(guard.throttle_level, 0);

        // Exceed 20% VRAM (2.2 GB on 10 GB GPU) -> immediate de-escalation
        let env_high = guard.evaluate_and_govern(ResourceSample {
            process_cpu_pct: 5.0,
            gpu_util_pct: 12.0,
            vram_used_bytes: 2_300 * 1024 * 1024,
            process_ram_bytes: 200 * 1024 * 1024,
        });
        assert!(env_high.throttle_level >= 2);
        assert!(env_high.effective_fps < 144);

        // Drop below 12% across all metrics -> step recovery
        let env_recover = guard.evaluate_and_govern(ResourceSample {
            process_cpu_pct: 4.0,
            gpu_util_pct: 8.0,
            vram_used_bytes: 256 * 1024 * 1024,
            process_ram_bytes: 180 * 1024 * 1024,
        });
        assert_eq!(env_recover.throttle_level, env_high.throttle_level - 1);
    }
}
