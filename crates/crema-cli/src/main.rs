mod lookcheck;
mod render;
mod scan;
mod tag;
mod thumbs;

use std::num::NonZeroU32;
use std::path::PathBuf;
use std::process::ExitCode;

use crema_core::{Flag, Rating};

const USAGE: &str = "usage:
  crema scan <dir>
  crema render <file> --out <x.jpg|x.png|x.tif> [--long-edge N]
  crema rate <file> <0-5>
  crema flag <file> <picked|rejected|none>
  crema thumbs <dir> [--cache <dir>]
  crema lookcheck <dir> [--limit N] [--cache <dir>] [--look none|ev,contrast,skew,white]";

#[derive(Debug, PartialEq)]
enum Command {
    Scan(PathBuf),
    Render {
        file: PathBuf,
        out: PathBuf,
        long_edge: Option<NonZeroU32>,
    },
    Rate(PathBuf, Rating),
    Flag(PathBuf, Flag),
    Thumbs {
        dir: PathBuf,
        cache: Option<PathBuf>,
    },
    Lookcheck {
        dir: PathBuf,
        limit: Option<usize>,
        cache: Option<PathBuf>,
        look: lookcheck::Look,
    },
}

fn parse(args: &[String]) -> Result<Command, String> {
    let strs: Vec<&str> = args.iter().map(String::as_str).collect();
    match strs.as_slice() {
        ["scan", dir] => Ok(Command::Scan(dir.into())),
        ["render", file, rest @ ..] => {
            let (mut out, mut long_edge) = (None, None);
            for pair in rest.chunks(2) {
                match pair {
                    ["--out", path] => out = Some(PathBuf::from(path)),
                    ["--long-edge", n] => {
                        long_edge =
                            Some(n.parse::<NonZeroU32>().map_err(|_| {
                                format!("--long-edge wants a positive number, not {n}")
                            })?)
                    }
                    _ => return Err(format!("unexpected arguments: {}", pair.join(" "))),
                }
            }
            Ok(Command::Render {
                file: file.into(),
                out: out.ok_or("render needs --out")?,
                long_edge,
            })
        }
        ["rate", file, stars] => {
            let rating = stars
                .parse::<u8>()
                .ok()
                .and_then(Rating::new)
                .ok_or_else(|| format!("a rating is 0 to 5, not {stars}"))?;
            Ok(Command::Rate(file.into(), rating))
        }
        ["flag", file, flag] => {
            let flag = match *flag {
                "picked" => Flag::Picked,
                "rejected" => Flag::Rejected,
                "none" => Flag::None,
                other => return Err(format!("a flag is picked, rejected, or none, not {other}")),
            };
            Ok(Command::Flag(file.into(), flag))
        }
        ["thumbs", dir] => Ok(Command::Thumbs {
            dir: dir.into(),
            cache: None,
        }),
        ["thumbs", dir, "--cache", cache] => Ok(Command::Thumbs {
            dir: dir.into(),
            cache: Some(cache.into()),
        }),
        ["lookcheck", dir, rest @ ..] => {
            let (mut limit, mut cache, mut look) = (None, None, lookcheck::Look::Default);
            for pair in rest.chunks(2) {
                match pair {
                    ["--look", text] => look = lookcheck::Look::parse(text)?,
                    ["--limit", n] => {
                        limit =
                            Some(n.parse::<usize>().ok().filter(|n| *n > 0).ok_or_else(|| {
                                format!("--limit wants a positive number, not {n}")
                            })?)
                    }
                    ["--cache", path] => cache = Some(PathBuf::from(path)),
                    _ => return Err(format!("unexpected arguments: {}", pair.join(" "))),
                }
            }
            Ok(Command::Lookcheck {
                dir: dir.into(),
                limit,
                cache,
                look,
            })
        }
        _ => Err("unknown command".into()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let command = match parse(&args) {
        Ok(command) => command,
        Err(reason) => {
            eprintln!("crema: {reason}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let result = match command {
        Command::Scan(dir) => scan::scan(&dir)
            .map(|report| print!("{report}"))
            .map_err(|e| e.to_string()),
        Command::Render {
            file,
            out,
            long_edge,
        } => render::run(&file, &out, long_edge),
        Command::Rate(file, rating) => tag::run(
            &file,
            crema_io::xmp::SidecarChange {
                rating: Some(rating),
                ..Default::default()
            },
        ),
        Command::Flag(file, flag) => tag::run(
            &file,
            crema_io::xmp::SidecarChange {
                flag: Some(flag),
                ..Default::default()
            },
        ),
        Command::Thumbs { dir, cache } => thumbs::run(&dir, cache.as_deref()),
        Command::Lookcheck {
            dir,
            limit,
            cache,
            look,
        } => lookcheck::run(&dir, limit, cache.as_deref(), look),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("crema: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn parses_every_command() {
        assert_eq!(parse(&args("scan /p")), Ok(Command::Scan("/p".into())));
        assert_eq!(
            parse(&args("render a.ORF --out b.jpg --long-edge 512")),
            Ok(Command::Render {
                file: "a.ORF".into(),
                out: "b.jpg".into(),
                long_edge: NonZeroU32::new(512),
            })
        );
        assert_eq!(
            parse(&args("render a.ORF --long-edge 64 --out b.png")),
            Ok(Command::Render {
                file: "a.ORF".into(),
                out: "b.png".into(),
                long_edge: NonZeroU32::new(64),
            })
        );
        assert_eq!(
            parse(&args("rate a.ORF 5")),
            Ok(Command::Rate("a.ORF".into(), Rating::MAX))
        );
        assert_eq!(
            parse(&args("rate a.ORF 0")),
            Ok(Command::Rate("a.ORF".into(), Rating::UNRATED))
        );
        for (word, flag) in [
            ("picked", Flag::Picked),
            ("rejected", Flag::Rejected),
            ("none", Flag::None),
        ] {
            assert_eq!(
                parse(&args(&format!("flag a.ORF {word}"))),
                Ok(Command::Flag("a.ORF".into(), flag))
            );
        }
        assert_eq!(
            parse(&args("thumbs /p --cache /tmp/c")),
            Ok(Command::Thumbs {
                dir: "/p".into(),
                cache: Some("/tmp/c".into()),
            })
        );
        assert_eq!(
            parse(&args("thumbs /p")),
            Ok(Command::Thumbs {
                dir: "/p".into(),
                cache: None,
            })
        );
        assert_eq!(
            parse(&args("lookcheck /p")),
            Ok(Command::Lookcheck {
                dir: "/p".into(),
                limit: None,
                cache: None,
                look: lookcheck::Look::Default,
            })
        );
        assert_eq!(
            parse(&args("lookcheck /p --cache /c --limit 40 --look none")),
            Ok(Command::Lookcheck {
                dir: "/p".into(),
                limit: Some(40),
                cache: Some("/c".into()),
                look: lookcheck::Look::None,
            })
        );
        assert_eq!(
            parse(&args("lookcheck /p --look 0.5,1.3,1.1,1")),
            Ok(Command::Lookcheck {
                dir: "/p".into(),
                limit: None,
                cache: None,
                look: lookcheck::Look::Custom(
                    crema_core::BaseLook::new(0.5, 1.3, 1.1, 1.0).unwrap()
                ),
            })
        );
    }

    #[test]
    fn rejects_bad_arguments() {
        for line in [
            "",
            "scan",
            "render a.ORF",
            "render a.ORF --out",
            "render a.ORF --out b.jpg --long-edge 0",
            "render a.ORF --out b.jpg --long-edge big",
            "render a.ORF --out b.jpg --size 3",
            "rate a.ORF 6",
            "rate a.ORF -1",
            "rate a.ORF",
            "flag a.ORF maybe",
            "thumbs /p --cache",
            "thumbs /p --cash /c",
            "lookcheck",
            "lookcheck /p --limit 0",
            "lookcheck /p --limit",
            "lookcheck /p --cache",
            "lookcheck /p --look 1",
            "lookcheck /p --look",
            "lookcheck /p --look 0,0,1,1",
            "export a.ORF",
        ] {
            assert!(parse(&args(line)).is_err(), "{line:?}");
        }
    }
}
