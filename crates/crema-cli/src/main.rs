mod lookcheck;
mod render;
mod scan;
mod tag;
mod thumbs;

use std::ffi::OsString;
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::process::ExitCode;

use crema_core::{Flag, Rating};
use crema_io::{Copyright, Dpi};
use crema_library::{Border, BorderWidth, Srgb8};

const USAGE: &str = "usage:
  crema scan <dir>
  crema render <file> --out <x.jpg|x.png|x.tif> [--long-edge N] [--dpi N]
               [--copyright TEXT] [--border PERCENT [--border-color #rrggbb]]
               [--ignore-edits]
  crema rate <file> <0-5>
  crema flag <file> <picked|rejected|none>
  crema thumbs <dir> [--cache <dir>]
  crema lookcheck <dir> [--limit N] [--cache <dir>] [--look none|ev,contrast,skew,white]
  crema --version";

#[derive(Debug, PartialEq)]
enum Command {
    Version,
    Scan(PathBuf),
    Render {
        file: PathBuf,
        out: PathBuf,
        options: render::Options,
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

/// Paths stay as the shell gave them, since a file name need not be text; every other word is
/// text.
fn parse(args: &[OsString]) -> Result<Command, String> {
    let (name, args) = args.split_first().ok_or("no command")?;
    match (name.to_str(), args) {
        (Some("--version"), []) => Ok(Command::Version),
        (Some("scan"), [dir]) => Ok(Command::Scan(dir.into())),
        (Some("render"), [file, rest @ ..]) => {
            let mut out = None;
            let mut options = render::Options::default();
            let (mut border_width, mut border_color) = (None, None);
            let mut words = rest.iter();
            while let Some(flag) = words.next() {
                if flag == "--ignore-edits" {
                    options.ignore_edits = true;
                    continue;
                }
                let value = words.next().ok_or_else(|| unexpected(&[flag]))?;
                let text = value.to_string_lossy();
                match flag.to_str() {
                    Some("--out") => out = Some(PathBuf::from(value)),
                    Some("--long-edge") => {
                        options.long_edge = Some(text.parse::<NonZeroU32>().map_err(|_| {
                            format!("--long-edge wants a positive number, not {text}")
                        })?)
                    }
                    Some("--dpi") => {
                        options.dpi = text.parse().ok().and_then(Dpi::new).ok_or_else(|| {
                            format!(
                                "--dpi wants a number from {} to {}, not {text}",
                                Dpi::MIN,
                                Dpi::MAX
                            )
                        })?
                    }
                    Some("--copyright") => {
                        let text = value.to_str().ok_or("--copyright is not UTF-8 text")?;
                        options.copyright =
                            Some(Copyright::new(text).map_err(|e| format!("--copyright: {e}"))?)
                    }
                    Some("--border") => {
                        border_width = Some(BorderWidth::parse_percent(&text).ok_or_else(|| {
                            format!("--border wants a percent from 0.5 to 10 in tenths, not {text}")
                        })?)
                    }
                    Some("--border-color") => {
                        border_color =
                            Some(Srgb8::parse(&text).ok_or_else(|| {
                                format!("--border-color wants #rrggbb, not {text}")
                            })?)
                    }
                    _ => return Err(unexpected(&[flag, value])),
                }
            }
            options.border = match (border_width, border_color) {
                (Some(width), color) => Some(Border {
                    width,
                    color: color.unwrap_or(Border::default().color),
                }),
                (None, Some(_)) => return Err("--border-color needs --border".into()),
                (None, None) => None,
            };
            Ok(Command::Render {
                file: file.into(),
                out: out.ok_or("render needs --out")?,
                options,
            })
        }
        (Some("rate"), [file, stars]) => {
            let stars = stars.to_string_lossy();
            let rating = stars
                .parse::<u8>()
                .ok()
                .and_then(Rating::new)
                .ok_or_else(|| format!("a rating is 0 to 5, not {stars}"))?;
            Ok(Command::Rate(file.into(), rating))
        }
        (Some("flag"), [file, flag]) => {
            let flag = match &*flag.to_string_lossy() {
                "picked" => Flag::Picked,
                "rejected" => Flag::Rejected,
                "none" => Flag::None,
                other => return Err(format!("a flag is picked, rejected, or none, not {other}")),
            };
            Ok(Command::Flag(file.into(), flag))
        }
        (Some("thumbs"), [dir]) => Ok(Command::Thumbs {
            dir: dir.into(),
            cache: None,
        }),
        (Some("thumbs"), [dir, flag, cache]) if flag == "--cache" => Ok(Command::Thumbs {
            dir: dir.into(),
            cache: Some(cache.into()),
        }),
        (Some("lookcheck"), [dir, rest @ ..]) => {
            let (mut limit, mut cache, mut look) = (None, None, lookcheck::Look::Default);
            for pair in rest.chunks(2) {
                let [flag, value] = pair else {
                    return Err(unexpected(&[&pair[0]]));
                };
                let text = value.to_string_lossy();
                match flag.to_str() {
                    Some("--look") => look = lookcheck::Look::parse(&text)?,
                    Some("--limit") => {
                        limit = Some(text.parse::<usize>().ok().filter(|n| *n > 0).ok_or_else(
                            || format!("--limit wants a positive number, not {text}"),
                        )?)
                    }
                    Some("--cache") => cache = Some(PathBuf::from(value)),
                    _ => return Err(unexpected(&[flag, value])),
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

fn unexpected(words: &[&OsString]) -> String {
    let words: Vec<_> = words.iter().map(|word| word.to_string_lossy()).collect();
    format!("unexpected arguments: {}", words.join(" "))
}

fn main() -> ExitCode {
    crema_io::silence_contained_panics();
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let command = match parse(&args) {
        Ok(command) => command,
        Err(reason) => {
            eprintln!("crema: {reason}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let result = match command {
        Command::Version => {
            println!("crema {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Command::Scan(dir) => scan::scan(&dir)
            .map(|report| print!("{report}"))
            .map_err(|e| e.to_string()),
        Command::Render { file, out, options } => render::run(&file, &out, &options),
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
    use std::os::unix::ffi::OsStringExt;

    fn args(line: &str) -> Vec<OsString> {
        line.split_whitespace().map(OsString::from).collect()
    }

    #[test]
    fn parses_every_command() {
        assert_eq!(parse(&args("scan /p")), Ok(Command::Scan("/p".into())));
        assert_eq!(
            parse(&args("render a.ORF --out b.jpg --long-edge 512")),
            Ok(Command::Render {
                file: "a.ORF".into(),
                out: "b.jpg".into(),
                options: render::Options {
                    long_edge: NonZeroU32::new(512),
                    ..render::Options::default()
                },
            })
        );
        assert_eq!(
            parse(&args("render a.ORF --long-edge 64 --out b.png")),
            Ok(Command::Render {
                file: "a.ORF".into(),
                out: "b.png".into(),
                options: render::Options {
                    long_edge: NonZeroU32::new(64),
                    ..render::Options::default()
                },
            })
        );
        let mut line = args("render a.ORF --out b.tif --dpi 240 --border 2.5");
        line.extend(
            [
                "--border-color",
                "#1A2b3c",
                "--copyright",
                " © 2026 Dan Quan ",
            ]
            .map(OsString::from),
        );
        assert_eq!(
            parse(&line),
            Ok(Command::Render {
                file: "a.ORF".into(),
                out: "b.tif".into(),
                options: render::Options {
                    long_edge: None,
                    border: Some(Border {
                        width: BorderWidth::new(25).unwrap(),
                        color: Srgb8([0x1a, 0x2b, 0x3c]),
                    }),
                    dpi: Dpi::new(240).unwrap(),
                    copyright: Some(Copyright::new("© 2026 Dan Quan").unwrap()),
                    ignore_edits: false,
                },
            })
        );
        assert_eq!(
            parse(&args("render a.ORF --ignore-edits --out b.jpg")),
            Ok(Command::Render {
                file: "a.ORF".into(),
                out: "b.jpg".into(),
                options: render::Options {
                    ignore_edits: true,
                    ..render::Options::default()
                },
            })
        );
        for (percent, permille) in [("0.5", 5), ("2", 20), ("10", 100), ("7.3", 73)] {
            let Ok(Command::Render { options, .. }) =
                parse(&args(&format!("render a --out b.jpg --border {percent}")))
            else {
                panic!("--border {percent}");
            };
            assert_eq!(
                options.border,
                Some(Border {
                    width: BorderWidth::new(permille).unwrap(),
                    color: Srgb8::WHITE,
                }),
                "--border {percent} is white by default"
            );
        }
        assert_eq!(
            render::Options::default().dpi.get(),
            300,
            "the CLI's default matches the export sheet's"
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
    fn a_path_keeps_its_bytes_and_other_words_must_be_text() {
        let latin1 = OsString::from_vec(b"/p/Jos\xe9".to_vec());
        assert_eq!(
            parse(&["scan".into(), latin1.clone()]),
            Ok(Command::Scan(latin1.clone().into()))
        );
        for flag in ["--copyright", "--dpi"] {
            let line = ["render", "a", "--out", "b.jpg", flag].map(OsString::from);
            let line = [&line[..], std::slice::from_ref(&latin1)].concat();
            assert!(parse(&line).is_err(), "{flag}");
        }
        assert!(parse(&[latin1]).is_err());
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
            "render a.ORF --out b.jpg --ignore-edits yes",
            "render a.ORF --out b.jpg --dpi 0",
            "render a.ORF --out b.jpg --dpi 9",
            "render a.ORF --out b.jpg --dpi 9600",
            "render a.ORF --out b.jpg --dpi 70000",
            "render a.ORF --out b.jpg --dpi high",
            "render a.ORF --out b.jpg --copyright",
            "render a.ORF --out b.jpg --border 0.4",
            "render a.ORF --out b.jpg --border 10.1",
            "render a.ORF --out b.jpg --border 2.55",
            "render a.ORF --out b.jpg --border -1",
            "render a.ORF --out b.jpg --border wide",
            "render a.ORF --out b.jpg --border NaN",
            "render a.ORF --out b.jpg --border 2 --border-color red",
            "render a.ORF --out b.jpg --border 2 --border-color #fff",
            "render a.ORF --out b.jpg --border-color #ffffff",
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
