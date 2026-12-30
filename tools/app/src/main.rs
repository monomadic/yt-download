use std::{env, os::unix::process::CommandExt, path::Path, process::Command};

fn main() {
    let error = Command::new("/bin/zsh")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .arg("tools/app/package.zsh")
        .args(env::args_os().skip(1))
        .exec();
    eprintln!("cargo bundle: {error}");
    std::process::exit(1);
}
