//! Local inference planning: hardware detection, model-fit hints and launch
//! commands for llama.cpp/vLLM with KV-cache and speculative-decoding options.

use std::path::Path;

use serde::{Deserialize, Serialize};
use tv_core::config::LocalConfig;
use tv_core::{TvError, TvResult};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Hardware {
    pub os: String,
    pub ram_mb: u64,
    pub gpus: Vec<Gpu>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Gpu {
    pub name: String,
    pub vram_mb: u64,
}

pub fn detect() -> Hardware {
    Hardware {
        os: std::env::consts::OS.into(),
        ram_mb: detect_ram_mb(),
        gpus: detect_gpus(),
    }
}

pub fn recommendation(hardware: &Hardware) -> String {
    let vram = hardware
        .gpus
        .iter()
        .map(|gpu| gpu.vram_mb)
        .max()
        .unwrap_or(0);
    if vram == 0 {
        return "CPU-only: prefer 1.5B-3B Q4 models, small context, and local-efficient mode"
            .into();
    }
    if vram < 6_000 {
        "4-6 GB VRAM: 3B-4B Q4 models; keep context <= 8k; CPU offload may be required".into()
    } else if vram < 9_000 {
        "8 GB VRAM: 7B-8B Q4 models; 8k-16k context; Q8 KV cache recommended".into()
    } else if vram < 16_000 {
        "12-16 GB VRAM: 14B Q4 or 8B Q5/Q6; 16k-32k context with Q8 KV cache".into()
    } else if vram < 32_000 {
        "24 GB VRAM: 32B Q4 or 14B Q6; 32k+ context; enable flash attention".into()
    } else {
        "32 GB+ VRAM: 32B+ Q5/Q6 or multiple GPUs; tune context and KV cache empirically".into()
    }
}

pub fn command(config: &LocalConfig) -> TvResult<Vec<String>> {
    if config.model.trim().is_empty() {
        return Err(TvError::Config(
            "local.model is required; set it in [local] or use --model".into(),
        ));
    }
    let mut args = Vec::new();
    match config.engine.as_str() {
        "llama.cpp" => {
            args.push(config.binary.clone());
            args.extend(["--model".into(), config.model.clone()]);
            args.extend(["--host".into(), config.host.clone()]);
            args.extend(["--port".into(), config.port.to_string()]);
            args.extend(["--ctx-size".into(), config.context.to_string()]);
            args.extend(["--n-gpu-layers".into(), config.gpu_layers.to_string()]);
            args.extend(["--cache-type-k".into(), config.kv_cache.clone()]);
            args.extend(["--cache-type-v".into(), config.kv_cache.clone()]);
            if config.flash_attention {
                args.push("--flash-attn".into());
            }
            if let Some(draft) = &config.draft_model {
                args.extend(["--model-draft".into(), draft.clone()]);
                args.extend([
                    "--draft-max".into(),
                    config.speculative_tokens.max(1).to_string(),
                ]);
            }
        }
        "vllm" => {
            args.push(config.binary.clone());
            args.push("serve".into());
            args.push(config.model.clone());
            args.extend(["--host".into(), config.host.clone()]);
            args.extend(["--port".into(), config.port.to_string()]);
            args.extend(["--max-model-len".into(), config.context.to_string()]);
            if config.flash_attention {
                args.push("--enable-prefix-caching".into());
            }
            if let Some(draft) = &config.draft_model {
                args.extend(["--speculative-model".into(), draft.clone()]);
                args.extend([
                    "--num-speculative-tokens".into(),
                    config.speculative_tokens.max(1).to_string(),
                ]);
            }
        }
        other => {
            return Err(TvError::Config(format!(
                "unsupported local engine `{other}` (expected llama.cpp or vllm)"
            )))
        }
    }
    Ok(args)
}

pub fn launch(config: &LocalConfig, dry_run: bool) -> TvResult<Option<std::process::Child>> {
    let args = command(config)?;
    if dry_run {
        println!("{}", args.join(" "));
        return Ok(None);
    }
    let (program, rest) = args
        .split_first()
        .ok_or_else(|| TvError::Config("empty local command".into()))?;
    let child = std::process::Command::new(program)
        .args(rest)
        .spawn()
        .map_err(|error| TvError::Config(format!("cannot start {program}: {error}")))?;
    Ok(Some(child))
}

pub fn binary_exists(config: &LocalConfig) -> bool {
    let path = Path::new(&config.binary);
    path.components().count() > 1 && path.is_file() || which::which(&config.binary).is_ok()
}

fn detect_ram_mb() -> u64 {
    #[cfg(target_os = "linux")]
    if let Ok(text) = std::fs::read_to_string("/proc/meminfo") {
        for line in text.lines() {
            if let Some(value) = line.strip_prefix("MemTotal:") {
                if let Some(kb) = value
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                {
                    return kb / 1024;
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    if let Ok(output) = std::process::Command::new("sysctl")
        .args(["-n", "hw.memsize"])
        .output()
    {
        if let Ok(text) = String::from_utf8(output.stdout) {
            if let Ok(bytes) = text.trim().parse::<u64>() {
                return bytes / 1024 / 1024;
            }
        }
    }
    #[cfg(windows)]
    if let Ok(output) = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "(Get-CimInstance Win32_ComputerSystem).TotalPhysicalMemory",
        ])
        .output()
    {
        if let Ok(text) = String::from_utf8(output.stdout) {
            if let Ok(bytes) = text.trim().parse::<u64>() {
                return bytes / 1024 / 1024;
            }
        }
    }
    0
}

fn detect_gpus() -> Vec<Gpu> {
    let Ok(output) = std::process::Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,memory.total",
            "--format=csv,noheader,nounits",
        ])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| {
            let (name, memory) = line.split_once(',')?;
            Some(Gpu {
                name: name.trim().to_string(),
                vram_mb: memory.trim().parse().unwrap_or(0),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_llama_cache_and_speculative_flags() {
        let config = LocalConfig {
            model: "model.gguf".into(),
            draft_model: Some("draft.gguf".into()),
            kv_cache: "q8_0".into(),
            speculative_tokens: 8,
            ..Default::default()
        };
        let args = command(&config).unwrap();
        assert!(args.contains(&"--cache-type-k".to_string()));
        assert!(args.contains(&"q8_0".to_string()));
        assert!(args.contains(&"--model-draft".to_string()));
    }

    #[test]
    fn hardware_detection_does_not_panic() {
        let hardware = detect();
        assert!(!hardware.os.is_empty());
        assert!(!recommendation(&hardware).is_empty());
    }
}
