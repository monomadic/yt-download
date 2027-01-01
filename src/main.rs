use anyhow::{Context, Result, bail};
use yt_download::{
    Action, Backend, Download, Manager, inspect,
    native::{self, Commit, Operation},
};

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let op = match args.as_slice() {
        [cmd, args @ ..] if cmd == "queue" => return queue(args),
        [cmd, v, a, path, p] if cmd == "pair" => Operation::Pair(v, a, path, p.parse()?),
        [cmd, url, path, p] if cmd == "start" => Operation::Start(url, path, p.parse()?),
        [cmd, path] if cmd == "resume" => Operation::Resume(path),
        [cmd, path, out] if cmd == "finish" => Operation::Finish(path, out),
        _ => bail!(
            "queue COMMAND | start URL FILE PERCENT | pair VIDEO AUDIO FILE PERCENT | resume FILE | finish FILE OUTPUT"
        ),
    };
    native::execute(op, &mut |commit| {
        match commit {
            Commit::Single(bytes, total) => println!("committed {bytes} / {total}"),
            Commit::Paired(bytes, generation) => {
                println!("committed {bytes} bytes (checkpoint {generation})")
            }
        }
        Ok(())
    })
}

fn queue(args: &[String]) -> Result<()> {
    let manager = Manager::open_default()?;
    match args {
        [cmd, url, dest, opts @ ..] if cmd == "add" => {
            let mut request = Download::new(url, dest);
            let mut options = opts.iter();
            while let Some(arg) = options.next() {
                match arg.as_str() {
                    "--native" => request.backend = Backend::Native,
                    "--format" => {
                        request.format = Some(options.next().context("missing format")?.clone())
                    }
                    "--cookies-from-browser" => {
                        request.browser = Some(options.next().context("missing browser")?.clone())
                    }
                    _ => bail!("unknown job option"),
                }
            }
            println!("{}", manager.enqueue(request)?);
        }
        [cmd] if cmd == "list" || cmd == "history" => {
            for j in manager.snapshot()? {
                if j.cleared && cmd == "list" {
                    continue;
                }
                let progress = j
                    .progress
                    .map(|p| {
                        format!(
                            "{} {} {} {}",
                            p.bytes,
                            p.total.map_or("NA".into(), |x| x.to_string()),
                            p.bytes_per_second.map_or("NA".into(), |x| x.to_string()),
                            p.eta_seconds.map_or("NA".into(), |x| x.to_string())
                        )
                    })
                    .unwrap_or_default();
                println!(
                    "{} {:?} {:?} {} {} {}",
                    j.id,
                    j.state,
                    j.backend,
                    j.destination.display(),
                    progress,
                    j.error.as_deref().unwrap_or("")
                );
            }
        }
        [cmd, rest @ ..] if cmd == "run" && rest.len() <= 1 => {
            if let Err(err) = manager.run(rest.first().map(|s| s.parse()).transpose()?.unwrap_or(2))
            {
                for j in manager.snapshot()? {
                    if let Some(e) = j.error {
                        eprintln!("Job {}: {e}", j.id)
                    }
                }
                return Err(err);
            }
        }
        [cmd, url] if cmd == "inspect" => {
            let info = inspect(url)?;
            println!("{}\n{}", info.metadata, info.formats);
        }
        [cmd, id] => manager.control(
            id.parse()?,
            match cmd.as_str() {
                "pause" => Action::Pause,
                "cancel" => Action::Cancel,
                "resume" => Action::Resume,
                "retry" => Action::Retry,
                "again" => Action::Again,
                _ => bail!("invalid command"),
            },
        )?,
        _ => bail!(
            "queue add URL OUTPUT.mkv [--format FORMAT] [--cookies-from-browser BROWSER] [--native] | inspect URL | list | history | run [N] | pause/resume/cancel/retry/again ID"
        ),
    }
    Ok(())
}
