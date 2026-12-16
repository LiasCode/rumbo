use std::env;
use std::path::PathBuf;
use std::time::Duration;

use crate::Result;

pub struct Options {
    pub model: String,
    pub filter: String,
    pub runs: usize,
    pub timeout: Duration,
    pub keep: bool,
    pub selftest: bool,
    pub out: Option<PathBuf>,
    pub settings: Vec<String>,
    pub binary: PathBuf,
}

impl Options {
    pub fn parse() -> Result<Self> {
        let mut options = Self {
            model: String::new(),
            filter: String::new(),
            runs: 1,
            timeout: Duration::from_secs(600),
            keep: false,
            selftest: false,
            out: None,
            settings: Vec::new(),
            binary: PathBuf::from("target/release/rumbo"),
        };
        let mut args = env::args().skip(1);

        while let Some(flag) = args.next() {
            let mut value = || args.next().ok_or_else(|| format!("{flag} needs a value"));
            match flag.as_str() {
                "-model" => options.model = value()?,
                "-task" => options.filter = value()?,
                "-runs" => options.runs = value()?.parse()?,
                "-timeout" => options.timeout = duration(&value()?)?,
                "-keep" => options.keep = true,
                "-selftest" => options.selftest = true,
                "-out" => options.out = Some(value()?.into()),
                "-set" => options.settings.push(value()?),
                "-binary" => options.binary = value()?.into(),
                _ => return Err(format!("unknown option {flag}; see evals/README.md").into()),
            }
        }

        if options.runs == 0 {
            return Err("-runs must be positive".into());
        }
        if !options.selftest {
            options.provider()?;
            options.binary = options
                .binary
                .canonicalize()
                .map_err(|_| "build rumbo with cargo build --release or give -binary <path>")?;
        }

        Ok(options)
    }

    pub fn provider(&self) -> Result<(&str, &str)> {
        self.model
            .split_once('/')
            .filter(|(p, m)| !p.is_empty() && !m.is_empty())
            .ok_or_else(|| "pass -model <provider>/<model> or -selftest".into())
    }
}

fn duration(value: &str) -> Result<Duration> {
    let (amount, scale) = match value.as_bytes().last() {
        Some(b's') => (&value[..value.len() - 1], 1),
        Some(b'm') => (&value[..value.len() - 1], 60),
        Some(b'h') => (&value[..value.len() - 1], 3600),
        _ => return Err("use a duration such as 30s or 10m".into()),
    };
    let seconds = amount
        .parse::<u64>()?
        .checked_mul(scale)
        .filter(|s| *s > 0)
        .ok_or("invalid duration")?;

    Ok(Duration::from_secs(seconds))
}
