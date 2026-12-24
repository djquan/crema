use std::path::PathBuf;
use std::process::ExitCode;

use crema_app::{Options, Script, Shell, parse_script};
use crema_library::{Config, ConfigLease, Dirs, Loaded};
use iced::window::{self, Position};
use iced::{Point, Size};

/// The smallest the window gets.
const MIN: Size = Size::new(640.0, 400.0);
/// The window's icon on Linux. A macOS bundle brings its own.
const ICON: &[u8] = include_bytes!("../../../assets/crema-256.png");

const USAGE: &str = "usage: crema-app [folder...]
       crema-app --version

environment:
  CREMA_CONFIG_DIR   use this config directory instead of the platform one
  CREMA_CACHE_DIR    use this cache directory instead of the platform one
  CREMA_DATA_DIR     use this directory for names and recognition models instead of the
                     platform one
  CREMA_WINDOW       initial window size, WIDTHxHEIGHT
  CREMA_SCREENSHOT   play CREMA_SCRIPT, save a PNG of the window here, and exit
  CREMA_SCRIPT       steps: wait-scan wait-thumbs wait-writes wait:MS key:[shift+|cmd+]KEY
                     click:N menu:N scroll:Y sweep:PX focus shot:PATH dump:PATH open[:N]
                     wait-render auto wait-auto edit:SECTION.SLIDER=V drag:SECTION.SLIDER=A..B/FRAMES
                     toggle:before|clipping|info|side|sync zoom:fit|in|out|PERCENT
                     expand:SECTION wheel:LINES thumb:PATH wait-export
                     export:open|start export:format=jpeg|png|tiff export:quality=N
                     export:size=none|PX export:border=none|PERCENT
                     export:border-color=black|white|gray|#RRGGBB export:dpi=N
                     export:metadata=keep|strip export:copyright=WORD export:folder=PATH
                     export:name=PATTERN export:after=none|reveal
                     crop:free|original|W:H|swap|guides=none|thirds|grid|angle=DEG
                     crop-drag:tl|t|tr|r|br|b|bl|l|move=DX:DY/FRAMES
                     crop-drag:rotate=DEGREES/FRAMES pan:left|right=DX:DY/FRAMES
                     mask:open|close|add=linear|radial|brush|subject|sky|select=N
                     mask:toggle=N|invert=N|remove=N|show=on|off mask-drag:X:Y=X:Y/FRAMES
                     wait-relocate quit unsaved scan-warnings curve-channel:rgb|red|green|blue
                     curve:X:Y=X:Y curve-remove:X:Y wb-auto pick:wb|hsl click-image:X:Y
                     type-search:TEXT type-folder:PATH add-folder
                     export:keep|stop-and-quit
                     settings recognize:people=small|large|off recognize:pets=on|off
                     recognize:subjects=on|off recognize:download|delete wait-recognize people wait-faces
                     people-name:N=NAME people-type:N=NAME people-open:NAME people-show:NAME
                     people-confirm:NAME people-rename:NAME people-dump:PATH";

fn main() -> ExitCode {
    crema_io::silence_contained_panics();
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("crema-app: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut open = Vec::new();
    for arg in std::env::args_os().skip(1) {
        if arg == "-h" || arg == "--help" {
            println!("{USAGE}");
            return Ok(());
        }
        if arg == "--version" {
            println!("crema-app {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        let path = PathBuf::from(&arg);
        open.push(std::fs::canonicalize(&path).map_err(|e| format!("{}: {e}", path.display()))?);
    }

    let system = Dirs::system();
    let dir = |var: &str, pick: fn(&Dirs) -> PathBuf| {
        std::env::var_os(var)
            .map(PathBuf::from)
            .or_else(|| system.as_ref().map(pick))
    };
    let config_dir = dir("CREMA_CONFIG_DIR", |d| d.config.clone());
    let cache_dir = dir("CREMA_CACHE_DIR", |d| d.cache.clone())
        .ok_or("no home directory for the thumbnail cache; set CREMA_CACHE_DIR")?;
    let data_dir = dir("CREMA_DATA_DIR", |d| d.data.clone())
        .ok_or("no home directory for names and models; set CREMA_DATA_DIR")?;
    let has_config = config_dir.is_some();
    let dirs = Dirs {
        config: config_dir.unwrap_or_default(),
        cache: cache_dir,
        data: data_dir,
    };
    let config_file = has_config.then(|| dirs.config_file());
    let config_lease = config_file
        .as_deref()
        .map(ConfigLease::acquire)
        .transpose()
        .map_err(|e| e.to_string())?;
    let Loaded { config, notice } = match &config_lease {
        Some(lease) => Config::load(lease.path()),
        None => Loaded {
            config: Config::default(),
            notice: None,
        },
    };
    if let Some(notice) = &notice {
        eprintln!("crema-app: {notice}");
    }

    let (size, position) = match std::env::var("CREMA_WINDOW") {
        Ok(text) => (
            parse_size(&text).ok_or_else(|| format!("CREMA_WINDOW: {text} is not WIDTHxHEIGHT"))?,
            Position::Default,
        ),
        Err(_) => match config.window {
            Some(placed) => (
                Size::new(placed.width.max(MIN.width), placed.height.max(MIN.height)),
                placed.x.zip(placed.y).map_or(Position::Default, |(x, y)| {
                    Position::Specific(Point::new(x, y))
                }),
            ),
            None => (Size::new(1280.0, 860.0), Position::Default),
        },
    };
    let script = match std::env::var_os("CREMA_SCREENSHOT") {
        Some(path) => {
            let steps = parse_script(&std::env::var("CREMA_SCRIPT").unwrap_or_default())?;
            Some(Script::new(steps, PathBuf::from(path)))
        }
        None => None,
    };

    let options = Options {
        open,
        config_lease,
        dirs,
        window: size,
        script,
        notice,
    };
    let options = std::cell::Cell::new(Some(options));
    iced::application(
        move || Shell::new(options.take().expect("iced boots once"), config.clone()),
        Shell::update,
        Shell::view,
    )
    .title(Shell::title)
    .theme(Shell::theme)
    .subscription(Shell::subscription)
    .window(window::Settings {
        size,
        position,
        min_size: Some(MIN),
        icon: Some(icon()?),
        #[cfg(target_os = "linux")]
        platform_specific: window::settings::PlatformSpecific {
            // The name of assets/photo.crema.app.desktop, which is how a desktop pairs them.
            application_id: "photo.crema.app".into(),
            ..Default::default()
        },
        exit_on_close_request: false,
        ..window::Settings::default()
    })
    .run()
    .map_err(|e| e.to_string())
}

fn icon() -> Result<window::Icon, String> {
    let image = image::load_from_memory(ICON)
        .map_err(|e| e.to_string())?
        .into_rgba8();
    let (width, height) = image.dimensions();
    window::icon::from_rgba(image.into_raw(), width, height).map_err(|e| e.to_string())
}

fn parse_size(text: &str) -> Option<Size> {
    let (w, h) = text.split_once('x')?;
    Some(Size::new(w.parse().ok()?, h.parse().ok()?))
}
