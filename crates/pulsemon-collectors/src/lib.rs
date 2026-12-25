#[cfg(feature = "cpu")]
pub mod cpu;
#[cfg(feature = "disk")]
pub mod disk;
#[cfg(feature = "gpu")]
pub mod gpu;
#[cfg(feature = "memory")]
pub mod memory;
#[cfg(feature = "network")]
pub mod network;
#[cfg(feature = "process")]
pub mod process;
#[cfg(feature = "sensor")]
pub mod sensor;

use pulsemon_core::{AppConfig, Collector};

/// Instantiate all enabled built-in collectors according to compile-time features and runtime AppConfig.
pub fn build_builtin_collectors(config: &AppConfig) -> Vec<Box<dyn Collector>> {
    let mut list: Vec<Box<dyn Collector>> = Vec::new();

    #[cfg(feature = "cpu")]
    if config.is_module_enabled("cpu") {
        list.push(Box::new(cpu::CpuCollector::new()));
    }

    #[cfg(feature = "memory")]
    if config.is_module_enabled("memory") {
        list.push(Box::new(memory::MemoryCollector::new()));
    }

    #[cfg(feature = "gpu")]
    if config.is_module_enabled("gpu") {
        list.push(Box::new(gpu::GpuCollector::new(
            config.modules.gpu_d3cold_anti_wake,
        )));
    }

    #[cfg(feature = "disk")]
    if config.is_module_enabled("disk") {
        list.push(Box::new(disk::DiskCollector::new()));
    }

    #[cfg(feature = "network")]
    if config.is_module_enabled("network") {
        list.push(Box::new(network::NetworkCollector::new()));
    }

    #[cfg(feature = "process")]
    if config.is_module_enabled("process") {
        list.push(Box::new(process::ProcessCollector::new(
            config.modules.process_detect_eco_qos,
            config.modules.process_max_rows,
        )));
    }

    #[cfg(feature = "sensor")]
    if config.is_module_enabled("sensor") {
        list.push(Box::new(sensor::SensorCollector::new(config.sensors.clone())));
    }

    list
}
