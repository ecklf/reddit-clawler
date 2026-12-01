use clap::{builder::EnumValueParser, Arg, ArgAction, Command, ValueEnum};
use owo_colors::OwoColorize;
use std::fmt;

#[derive(Debug)]
pub struct CliSharedOptions {
    pub sources: Vec<LookupSource>,
    pub archive_subreddit: Option<String>,
    pub concurrency: u16,
    pub mock: Option<String>,
    pub output: String,
    pub cookies: Option<String>,
    pub skip: bool,
    pub verbose: bool,
    pub limit: Option<u32>,
    pub external_limit: Option<u32>,
    pub force: bool,
    pub update: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum LookupSource {
    Reddit,
    ArcticShift,
}

#[cfg(test)]
mod source_tests {
    use super::*;

    #[test]
    fn lookup_sources_are_reddit_and_arctic_shift_only() {
        let names: Vec<_> = LookupSource::value_variants()
            .iter()
            .map(|source| source.to_possible_value().unwrap().get_name().to_owned())
            .collect();
        assert_eq!(names, ["reddit", "arctic-shift"]);
    }
}

#[derive(Debug)]
pub struct CliRedditCommand {
    pub resource: String,
    pub category: RedditCategoryFilter,
    pub timeframe: RedditTimeframeFilter,
    pub options: CliSharedOptions,
}

#[derive(Debug)]
pub enum CliCommand {
    User(CliRedditCommand),
    Search(CliRedditCommand),
    Subreddit(CliRedditCommand),
}

#[derive(Debug, Clone, PartialEq, Eq, ValueEnum)]
pub enum RedditCategoryFilter {
    Hot,
    New,
    Top,
    Rising,
    Controversial,
}

impl fmt::Display for RedditCategoryFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let category_str = match self {
            RedditCategoryFilter::Hot => "hot",
            RedditCategoryFilter::New => "new",
            RedditCategoryFilter::Top => "top",
            RedditCategoryFilter::Rising => "rising",
            RedditCategoryFilter::Controversial => "controversial",
        };
        write!(f, "{}", category_str)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, ValueEnum)]
pub enum RedditTimeframeFilter {
    Hour,
    Day,
    Week,
    Month,
    Year,
    All,
}

impl fmt::Display for RedditTimeframeFilter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let timeframe_str = match self {
            RedditTimeframeFilter::Hour => "hour".to_string(),
            RedditTimeframeFilter::Day => "day".to_string(),
            RedditTimeframeFilter::Week => "week".to_string(),
            RedditTimeframeFilter::Month => "month".to_string(),
            RedditTimeframeFilter::Year => "year".to_string(),
            RedditTimeframeFilter::All => "all".to_string(),
        };
        write!(f, "{}", timeframe_str)
    }
}

pub fn run() -> CliCommand {
    let shared_args = &[
        Arg::new("sources")
            .long("sources")
            .help("Post lookup sources (comma-separated); archives use newest-first order")
            .value_delimiter(',')
            .value_parser(EnumValueParser::<LookupSource>::new())
            .default_value("reddit"),
        Arg::new("archive-subreddit")
            .long("archive-subreddit")
            .help("Restrict archive keyword searches to this subreddit (required by Arctic Shift)"),
        Arg::new("verbose")
            .short('v')
            .long("verbose")
            .long_help("Print verbose output")
            .action(ArgAction::SetTrue),
        Arg::new("skip")
            .long("skip")
            .long_help("Skips download tasks for development purposes")
            .action(clap::ArgAction::SetTrue)
            .required(false)
            .hide(true),
        Arg::new("mock")
            .long("mock")
            .long_help("Pass a mock of a Reddit API response for development purposes")
            .action(clap::ArgAction::Set)
            .required(false)
            .hide(true),
        Arg::new("tasks")
            .short('t')
            .long("tasks")
            .long_help("Amount of tasks spawned for download [1-100]")
            .value_name("tasks")
            .value_parser(clap::value_parser!(u16).range(1..=100))
            .default_value("10")
            .action(clap::ArgAction::Set),
        Arg::new("limit")
            .short('l')
            .long("limit")
            .long_help("Limit Reddit listing pages per feed; use --external-limit for archives")
            .value_name("limit")
            .value_parser(clap::value_parser!(u32))
            .action(clap::ArgAction::Set),
        Arg::new("external-limit")
            .long("external-limit")
            .long_help("Limit Arctic Shift listing pages; omitted means unlimited, 0 skips archive requests. Retries do not count as extra pages")
            .value_name("PAGES")
            .value_parser(clap::value_parser!(u32))
            .action(ArgAction::Set),
        Arg::new("force")
            .short('f')
            .long("force")
            .long_help("Force download of posts")
            .value_name("force")
            .action(clap::ArgAction::SetTrue)
            .required(false),
        Arg::new("update")
            .short('u')
            .long("update")
            .long_help("Update cache only without downloading files")
            .action(clap::ArgAction::SetTrue)
            .required(false),
        Arg::new("output")
            .short('o')
            .long("output")
            .long_help("File download output directory")
            .value_name("PATH")
            .default_value("output")
            .action(clap::ArgAction::Set),
        Arg::new("cookies")
            .short('c')
            .long("cookies")
            .long_help(
                "Load Reddit cookies from a browser-export JSON or Netscape-format text file",
            )
            .value_name("PATH")
            .action(clap::ArgAction::Set),
    ];

    let cmd = Command::new("reddit-clawler")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Crawler for Reddit posts")
        .subcommand_required(true)
        .subcommand(
            Command::new("user")
                .about("Download posts from a specific user")
                .arg(Arg::new("resource").required(true).index(1))
                .arg(
                    Arg::new("category")
                        .long("category")
                        .long_help("Category for posts")
                        .value_name("hot|new|rising|top|controversial")
                        .value_parser(EnumValueParser::<RedditCategoryFilter>::new())
                        .required(true),
                )
                .arg(
                    Arg::new("timeframe")
                        .long("timeframe")
                        .long_help(
                            "Timeframe for posts - needed when using category top|controversial",
                        )
                        .value_name("hour|day|week|month|year|all")
                        .value_parser(EnumValueParser::<RedditTimeframeFilter>::new())
                        .required_if_eq("category", "top")
                        .required_if_eq("category", "controversial"),
                )
                .args(shared_args.clone()),
        )
        .subcommand(
            Command::new("search")
                .about("Download posts from a specific search term")
                .arg(Arg::new("resource").required(true).index(1))
                .arg(
                    Arg::new("category")
                        .long("category")
                        .long_help("Category for posts")
                        .value_name("hot|new|rising|top|controversial")
                        .value_parser(EnumValueParser::<RedditCategoryFilter>::new())
                        .required(true),
                )
                .arg(
                    Arg::new("timeframe")
                        .long("timeframe")
                        .long_help(
                            "Timeframe for posts - needed when using category top|controversial",
                        )
                        .value_name("hour|day|week|month|year|all")
                        .value_parser(EnumValueParser::<RedditTimeframeFilter>::new())
                        .required_if_eq("category", "top")
                        .required_if_eq("category", "controversial"),
                )
                .args(shared_args.clone()),
        )
        .subcommand(
            Command::new("subreddit")
                .about("Download posts from a specific subreddit")
                .arg(Arg::new("resource").required(true).index(1))
                .arg(
                    Arg::new("category")
                        .long("category")
                        .long_help("Category for posts")
                        .value_name("hot|new|rising|top|controversial")
                        .value_parser(EnumValueParser::<RedditCategoryFilter>::new())
                        .required(true),
                )
                .arg(
                    Arg::new("timeframe")
                        .long("timeframe")
                        .long_help(
                            "Timeframe for posts - needed when using category top|controversial",
                        )
                        .value_name("hour|day|week|month|year|all")
                        .value_parser(EnumValueParser::<RedditTimeframeFilter>::new())
                        .required_if_eq("category", "top")
                        .required_if_eq("category", "controversial"),
                )
                .args(shared_args.clone()),
        );

    let matches = cmd.get_matches();

    let get_shared_options = |m: &clap::ArgMatches| {
        let concurrency = m.get_one::<u16>("tasks").unwrap().to_owned();
        let mock = m.get_one::<String>("mock").cloned();
        let output = m.get_one::<String>("output").unwrap().to_owned();
        let cookies = m.get_one::<String>("cookies").cloned();
        let skip = m.get_one::<bool>("skip").unwrap().to_owned();
        let verbose = m.get_one::<bool>("verbose").unwrap().to_owned();
        let limit = m.get_one::<u32>("limit").copied();
        let force = m.get_one::<bool>("force").unwrap().to_owned();
        let update = m.get_one::<bool>("update").unwrap().to_owned();

        CliSharedOptions {
            external_limit: m.get_one::<u32>("external-limit").copied(),
            sources: m
                .get_many::<LookupSource>("sources")
                .unwrap()
                .copied()
                .collect(),
            archive_subreddit: m.get_one::<String>("archive-subreddit").cloned(),
            concurrency,
            mock,
            output,
            cookies,
            skip,
            verbose,
            limit,
            force,
            update,
        }
    };

    let get_inputs = |m: &clap::ArgMatches| -> (
        String,
        RedditCategoryFilter,
        RedditTimeframeFilter,
        CliSharedOptions,
    ) {
        let resource = m.get_one::<String>("resource").unwrap().to_string();
        let category = m
            .get_one::<RedditCategoryFilter>("category")
            .unwrap()
            .to_owned();

        let timeframe = match category {
            RedditCategoryFilter::Hot
            | RedditCategoryFilter::New
            | RedditCategoryFilter::Rising => {
                let category = category.to_string();
                if let Some(tf) = m.get_one::<RedditTimeframeFilter>("timeframe") {
                    println!(
                        "Unncessary timeframe {} for category {} provided - ignoring",
                        tf.bold(),
                        category.bold()
                    );
                };
                RedditTimeframeFilter::All
            }
            _ => m
                .get_one::<RedditTimeframeFilter>("timeframe")
                .unwrap()
                .to_owned(),
        };

        let shared_options = get_shared_options(m);
        (resource, category, timeframe, shared_options)
    };

    match matches.subcommand() {
        Some(("user", m)) => {
            let (resource, category, timeframe, options)= get_inputs(m);
            CliCommand::User(CliRedditCommand {
                resource,
                category,
                timeframe,
                options
            })
        }
        Some(("subreddit", m)) => {
            let (resource, category, timeframe, options)= get_inputs(m);
            CliCommand::Subreddit(CliRedditCommand {
                resource,
                category,
                timeframe,
                options
            })
        }
        Some(("search", m)) => {
            let (resource, category, timeframe, options)= get_inputs(m);
            CliCommand::Search(CliRedditCommand {
                resource,
                category,
                timeframe,
                options
            })
        }
        _ => unreachable!(
            "Subcommand not found. Please file an issue: https://github.com/ecklf/reddit-clawler/issues/new"
        ),
    }
}
