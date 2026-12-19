//! 简单哈希基准：单算法吞吐 + 固定并发下的七种算法总耗时。
//!
//! 用法（release 更能代表实际发布性能）：
//! cargo run --release -p bosun-core --example hash_bench -- 64 4

use std::collections::VecDeque;
use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

use bosun_core::file_hash::{hash_file, hash_file_cancellable, HashAlgorithm};

#[cfg(windows)]
mod cpu {
    use std::ffi::c_void;

    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessTimes(
            process: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }

    fn seconds(time: FileTime) -> f64 {
        ((time.high as u64) << 32 | time.low as u64) as f64 / 10_000_000.0
    }

    pub fn total_seconds() -> f64 {
        unsafe {
            let mut creation = FileTime { low: 0, high: 0 };
            let mut exit = FileTime { low: 0, high: 0 };
            let mut kernel = FileTime { low: 0, high: 0 };
            let mut user = FileTime { low: 0, high: 0 };
            if GetProcessTimes(
                GetCurrentProcess(),
                &mut creation,
                &mut exit,
                &mut kernel,
                &mut user,
            ) == 0
            {
                return 0.0;
            }
            seconds(kernel) + seconds(user)
        }
    }
}

#[cfg(not(windows))]
mod cpu {
    pub fn total_seconds() -> f64 {
        0.0
    }
}

fn main() {
    let mut args = std::env::args().skip(1);
    let size_mb = args
        .next()
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(64)
        .max(1);
    let concurrency = args
        .next()
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(4)
        .clamp(1, HashAlgorithm::ALL.len());

    let (path, own_file) = match args.next() {
        Some(path) => (PathBuf::from(path), false),
        None => (make_bench_file(size_mb), true),
    };
    let bytes = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
    if bytes == 0 {
        eprintln!("空文件或无元数据：{}", path.display());
        if own_file {
            let _ = std::fs::remove_file(&path);
        }
        return;
    }
    println!(
        "file={} bytes={} ({:.1} MiB) concurrency={}",
        path.display(),
        bytes,
        bytes as f64 / 1048576.0,
        concurrency
    );

    println!("-- single algorithm, one thread --");
    for algorithm in HashAlgorithm::ALL {
        let started = Instant::now();
        match hash_file(&path, algorithm) {
            Ok(digest) => {
                let elapsed = started.elapsed();
                let mib = bytes as f64 / 1048576.0;
                println!(
                    "{}: {:.0} MiB/s ({:.3}s) {}",
                    algorithm.label(),
                    mib / elapsed.as_secs_f64().max(0.000_001),
                    elapsed.as_secs_f64(),
                    &digest[..digest.len().min(16)]
                );
            }
            Err(error) => println!("{}: {error}", algorithm.label()),
        }
    }

    println!("-- all algorithms, pool concurrency {concurrency} --");
    let queue = Arc::new(Mutex::new(
        HashAlgorithm::ALL.into_iter().collect::<VecDeque<_>>(),
    ));
    let (send, receive) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let cpu_start = cpu::total_seconds();
    let started = Instant::now();
    let mut workers = Vec::new();
    for _ in 0..concurrency {
        let queue = queue.clone();
        let send = send.clone();
        let cancel = cancel.clone();
        let path = path.clone();
        workers.push(std::thread::spawn(move || loop {
            let algorithm = {
                let mut queue = queue.lock().unwrap();
                queue.pop_front()
            };
            let Some(algorithm) = algorithm else { break };
            let result = hash_file_cancellable(&path, algorithm, Some(&cancel));
            let _ = send.send((algorithm, result));
        }));
    }
    drop(send);
    let mut completed = 0;
    for (algorithm, result) in receive {
        completed += 1;
        match result {
            Ok(digest) => println!(
                "{:>8}  {}",
                algorithm.label(),
                &digest[..digest.len().min(24)]
            ),
            Err(error) => println!("{:>8}  ERROR {error}", algorithm.label()),
        }
    }
    for worker in workers {
        let _ = worker.join();
    }
    let elapsed = started.elapsed();
    let cpu_elapsed = (cpu::total_seconds() - cpu_start).max(0.0);
    let mib = bytes as f64 / 1048576.0;
    let throughput = mib / elapsed.as_secs_f64().max(0.000_001);
    let cores = if elapsed.as_secs_f64() > 0.0 {
        cpu_elapsed / elapsed.as_secs_f64()
    } else {
        0.0
    };
    println!(
        "completed={completed} wall={:.3}s cpu={:.3}s cores~{:.2} throughput={:.0} MiB/s",
        elapsed.as_secs_f64(),
        cpu_elapsed,
        cores,
        throughput
    );
    println!(
        "estimated file size for 3s: {:.0} MiB ({:.2} GiB)",
        throughput * 3.0,
        throughput * 3.0 / 1024.0
    );

    if own_file {
        let _ = std::fs::remove_file(&path);
    }
}

fn make_bench_file(size_mb: u64) -> PathBuf {
    let path = std::env::temp_dir().join(format!("bosun-hash-bench-{}.bin", std::process::id()));
    let mut file = File::create(&path).expect("create bench file");
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut state = 0x9e37_79b9_7f4a_7c15u64;
    for chunk in 0..size_mb {
        for (index, byte) in buffer.iter_mut().enumerate() {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            *byte = (state as u8) ^ ((index + chunk as usize) as u8);
        }
        file.write_all(&buffer).expect("write bench file");
    }
    file.flush().ok();
    path
}
