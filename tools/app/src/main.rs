use std::{env, os::unix::process::CommandExt, path::Path, process::Command};

#[path = "../../../ui/updates.rs"]
mod updates;

fn main() {
    // package.zsh calls back with this to add the Dock menu of the closed app.
    let args: Vec<_> = env::args_os().skip(1).collect();
    if let [flag, app] = &args[..]
        && flag == "--dock-tile"
    {
        if let Err(error) = updates::UPDATES.add_dock_tile(Path::new(app)) {
            eprintln!("error: {error}");
            std::process::exit(1);
        }
        return;
    }
    let error = Command::new("/bin/zsh")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .arg("tools/app/package.zsh")
        .args(args)
        .env(
            "BUNDLER",
            env::current_exe().expect("this program has a path"),
        )
        .exec();
    eprintln!("cargo bundle: {error}");
    std::process::exit(1);
}
