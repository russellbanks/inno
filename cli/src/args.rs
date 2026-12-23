use std::path::PathBuf;

use clap::{CommandFactory, FromArgMatches, Parser, parser::ValueSource};
use regex::Regex;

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
    /// Other users can see a password given here in the list of running processes, which
    /// INNEX_PASSWORD avoids. A password from INNEX_PASSWORD is used only for installers that
    /// need one, and a wrong one is reported without stopping innex. Give a password that
    /// starts with `-` as `--password=-secret`.
    #[arg(short, long, env = "INNEX_PASSWORD", hide_env_values = true)]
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
    /// Parses the command line, as [`Parser::parse`] does, also noting where the password came
    /// from. Exits with clap's message if the arguments are invalid.
    #[must_use]
    pub fn read() -> Self {
        Self::read_from(std::env::args_os()).unwrap_or_else(|error| error.exit())
    }

    fn read_from<I, T>(arguments: I) -> clap::error::Result<Self>
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        let matches = Self::command().try_get_matches_from(arguments)?;
        let mut args = Self::from_arg_matches(&matches)?;
        args.password_from_environment =
            matches.value_source("password") == Some(ValueSource::EnvVariable);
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

#[cfg(test)]
mod tests {
    use clap::{CommandFactory, error::ErrorKind};

    use super::{Args, Command, Password};

    fn parse(args: &[&str]) -> Result<Command, ErrorKind> {
        Args::read_from(["innex", "setup.exe"].iter().chain(args))
            .map(|args| args.into_parts().2)
            .map_err(|error| error.kind())
    }

    fn password(args: &[&str]) -> Option<Password> {
        Args::read_from(["innex", "setup.exe"].iter().chain(args))
            .unwrap()
            .into_parts()
            .1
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
    fn the_password_can_come_from_the_environment_and_is_never_shown() {
        // Setting the variable here would race the other tests, and needs
        // `unsafe` in this edition, so the definition is checked instead.
        let command = Args::command();
        let password = command
            .get_arguments()
            .find(|argument| argument.get_id() == "password")
            .unwrap();
        assert_eq!(
            password.get_env(),
            Some(std::ffi::OsStr::new("INNEX_PASSWORD"))
        );
        assert!(password.is_hide_env_values_set());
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
