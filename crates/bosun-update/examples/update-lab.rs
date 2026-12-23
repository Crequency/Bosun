use std::{env, fs, path::Path, process::ExitCode};

use bosun_update::lab;
use semver::Version;

fn main() -> ExitCode {
    match run() {
        Ok(packages) => {
            println!(
                "{}",
                serde_json::to_string(&packages).expect("serialize package names")
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<lab::Packages, String> {
    let args: Vec<_> = env::args().skip(1).collect();
    let [command, root, cache, staged, current, extra] = args.as_slice() else {
        return Err(
            "usage: update-lab <stage|verify|verify-rollback> ROOT CACHE STAGED CURRENT <CA|CANDIDATE>".into(),
        );
    };
    let root = fs::read(root).map_err(|err| err.to_string())?;
    let current = Version::parse(current).map_err(|err| err.to_string())?;
    let (cache, staged) = (Path::new(cache), Path::new(staged));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| err.to_string())?;
    runtime.block_on(async {
        match command.as_str() {
            "stage" => {
                let ca = fs::read(extra).map_err(|err| err.to_string())?;
                lab::stage(&root, &ca, cache, staged, &current).await
            }
            "verify" | "verify-rollback" => {
                let candidate = Version::parse(extra).map_err(|err| err.to_string())?;
                lab::verify(
                    &root,
                    cache,
                    staged,
                    &current,
                    &candidate,
                    command == "verify-rollback",
                )
                .await
            }
            _ => Err("unknown lab command".into()),
        }
    })
}
