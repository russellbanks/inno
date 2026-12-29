use std::{ffi::OsString, path::PathBuf};

use anstream::eprintln;
use clap::Parser;
use regex::Regex;

/// The environment variable that can hold the password instead of `--password`.
pub const PASSWORD_VARIABLE: &str = "INNEX_PASSWORD";

#[derive(Debug, Parser)]
#[command(version)]
pub struct Args {
    /// The path to the Inno Setup installer executable
    path: PathBuf,

    /// Output a debug representation of the entire Inno Setup structure
    #[arg(short, long, conflicts_with = "extract")]
    debug: bool,

    /// Extract files to the given directory
    #[arg(short, long, value_name = "DIRECTORY")]
    extract: Option<PathBuf>,

    /// Only extract files whose extracted path, such as `app/bin/foo.dll`, matches this regex
    #[arg(short, long, value_name = "REGEX", requires = "extract")]
    filter: Option<Regex>,

    /// The installer's password, to read setup data or extract files that it encrypts.
    ///
    /// Other users can see a password given here in the list of running processes. To avoid
    /// that, put it in INNEX_PASSWORD instead, which is read when --password is not given. A
    /// password from INNEX_PASSWORD is used only for installers that need one. If it is wrong for
    /// an installer that can be read without it, innex says so and carries on. Give a password
    /// that starts with `-` as `--password=-secret`.
    #[arg(short, long)]
    password: Option<String>,

    /// Whether `password` came from INNEX_PASSWORD rather than the command line.
    #[arg(skip)]
    password_from_environment: bool,
}

/// A password for the installer, and where it came from.
#[derive(Debug, PartialEq, Eq)]
pub struct Password {
    pub value: String,
    /// Whether it came from INNEX_PASSWORD, and so may have been left there
    /// for some other installer.
    pub from_environment: bool,
}

/// What innex was asked to do with the installer.
#[derive(Debug)]
pub enum Command {
    /// Browse it in the terminal.
    View,
    /// Print its parsed structure.
    Dump,
    /// Extract its files into `destination`, only those matching `filter` if one is given.
    Extract {
        destination: PathBuf,
        filter: Option<Regex>,
    },
}

impl Args {
    /// Parses the command line, as [`Parser::parse`] does, and takes the password from
    /// [`PASSWORD_VARIABLE`] if it was not given. Exits with clap's message if the arguments are
    /// invalid.
    #[must_use]
    pub fn read() -> Self {
        Self::read_from(std::env::args_os(), || {
            environment_password(std::env::var_os(PASSWORD_VARIABLE))
        })
        .unwrap_or_else(|error| error.exit())
    }

    /// Parses `arguments`, and calls `environment` for the password only if they are valid and
    /// don't give one, so a warning about the variable comes only when it would have been used.
    fn read_from<I, T, E>(arguments: I, environment: E) -> clap::error::Result<Self>
    where
        I: IntoIterator<Item = T>,
        T: Into<OsString> + Clone,
        E: FnOnce() -> Option<String>,
    {
        let mut args = Self::try_parse_from(arguments)?;
        if args.password.is_none()
            && let Some(password) = environment()
        {
            args.password = Some(password);
            args.password_from_environment = true;
        }
        Ok(args)
    }

    /// Returns the installer's path, its password if one was given, and what to do with it.
    ///
    /// An empty password counts as none, since Inno Setup takes an empty one to mean there is no
    /// password, and an empty INNEX_PASSWORD is most likely a secret that was never filled in.
    #[must_use]
    pub fn into_parts(self) -> (PathBuf, Option<Password>, Command) {
        let command = match (self.debug, self.extract) {
            (true, _) => Command::Dump,
            (false, Some(destination)) => Command::Extract {
                destination,
                filter: self.filter,
            },
            (false, None) => Command::View,
        };
        let password = self
            .password
            .filter(|password| !password.is_empty())
            .map(|value| Password {
                value,
                from_environment: self.password_from_environment,
            });
        (self.path, password, command)
    }
}

/// Decodes the value of [`PASSWORD_VARIABLE`].
///
/// One that is not valid Unicode is not used, with a warning, rather than stopping innex, since it
/// may have been left there for some other installer.
fn environment_password(value: Option<OsString>) -> Option<String> {
    value?
        .into_string()
        .inspect_err(|_| {
            eprintln!("Warning: not using {PASSWORD_VARIABLE}, because it is not valid Unicode");
        })
        .ok()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use clap::{CommandFactory, error::ErrorKind};

    use super::{Args, Command, Password, environment_password};

    fn parse(args: &[&str]) -> Result<Command, ErrorKind> {
        Args::read_from(["innex", "setup.exe"].iter().chain(args), || None)
            .map(|args| args.into_parts().2)
            .map_err(|error| error.kind())
    }

    fn password_with(args: &[&str], environment: Option<&str>) -> Option<Password> {
        Args::read_from(["innex", "setup.exe"].iter().chain(args), || {
            environment.map(str::to_owned)
        })
        .unwrap()
        .into_parts()
        .1
    }

    fn password(args: &[&str]) -> Option<Password> {
        password_with(args, None)
    }

    #[test]
    fn definition_is_valid() {
        Args::command().debug_assert();
    }

    #[test]
    fn modes() {
        assert!(matches!(parse(&[]), Ok(Command::View)));
        assert!(matches!(parse(&["--debug"]), Ok(Command::Dump)));
        assert!(matches!(
            parse(&["-e", "out"]),
            Ok(Command::Extract { filter: None, .. })
        ));
        assert!(matches!(
            parse(&["-e", "out", "-f", r"\.dll$"]),
            Ok(Command::Extract {
                filter: Some(_),
                ..
            })
        ));
    }

    #[test]
    fn a_password_goes_with_any_mode() {
        for mode in [&[][..], &["--debug"], &["-e", "out"]] {
            let args = Args::read_from(
                ["innex", "setup.exe", "--password", "secret"]
                    .iter()
                    .chain(mode),
                || None,
            )
            .unwrap();
            assert_eq!(
                args.into_parts().1,
                Some(Password {
                    value: "secret".to_owned(),
                    from_environment: false,
                })
            );
        }
    }

    #[test]
    fn an_empty_password_is_no_password() {
        assert_eq!(password(&["--password", ""]), None);
        assert_eq!(password(&["-p="]), None);
    }

    #[test]
    fn a_password_starting_with_a_hyphen_is_given_with_an_equals_sign() {
        let expected = Some(Password {
            value: "-secret".to_owned(),
            from_environment: false,
        });
        assert_eq!(password(&["--password=-secret"]), expected);
        assert_eq!(password(&["-p-secret"]), expected);
    }

    #[test]
    fn the_password_can_come_from_the_environment() {
        assert_eq!(
            password_with(&[], Some("secret")),
            Some(Password {
                value: "secret".to_owned(),
                from_environment: true,
            })
        );
        assert_eq!(password_with(&[], Some("")), None);
    }

    #[test]
    fn a_password_on_the_command_line_wins_over_the_environment() {
        assert_eq!(
            password_with(&["-p", "given"], Some("left over")),
            Some(Password {
                value: "given".to_owned(),
                from_environment: false,
            })
        );
    }

    /// So a warning that it can't be used comes only when it would have been.
    #[test]
    fn the_environment_is_read_only_for_a_password_that_was_not_given() {
        let unread = || -> Option<String> { panic!("INNEX_PASSWORD was read") };
        for args in [
            &["-p", "given"][..],
            &["--version"],
            &["--help"],
            &["--no-such-flag"],
        ] {
            let _ = Args::read_from(["innex", "setup.exe"].iter().chain(args), unread);
        }
    }

    #[test]
    #[cfg(any(windows, unix))]
    fn a_password_in_the_environment_that_is_not_unicode_is_not_used() {
        #[cfg(windows)]
        let invalid = {
            use std::os::windows::ffi::OsStringExt;
            // An unpaired surrogate.
            OsString::from_wide(&[u16::from(b'p'), 0xD800])
        };
        #[cfg(unix)]
        let invalid = {
            use std::os::unix::ffi::OsStringExt;
            // `pä` in Latin-1.
            OsString::from_vec(vec![b'p', 0xE4])
        };

        assert_eq!(environment_password(Some(invalid)), None);
        assert_eq!(
            environment_password(Some(OsString::from("pä"))),
            Some("pä".to_owned())
        );
        assert_eq!(environment_password(None), None);
    }

    #[test]
    fn rejects_meaningless_combinations() {
        assert_eq!(
            parse(&["--debug", "-e", "out"]).unwrap_err(),
            ErrorKind::ArgumentConflict
        );
        assert_eq!(
            parse(&["-f", "x"]).unwrap_err(),
            ErrorKind::MissingRequiredArgument
        );
        assert_eq!(
            parse(&["-e", "out", "-f", "("]).unwrap_err(),
            ErrorKind::ValueValidation
        );
    }
}
