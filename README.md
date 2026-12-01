# Reddit Clawler 🐾

A command-line tool written in Rust that crawls Reddit posts from a user, subreddit, or search term.

## Usage

Install [yt-dlp](https://github.com/yt-dlp/yt-dlp) for video downloads. For Reddit
lookups, please export cookies from a logged-in Reddit browser session: Reddit's
current access restrictions can block anonymous requests and legacy JSON listings.
Pass the export (JSON or Netscape format) with `--cookies`, including `reddit_session`
and, when available, `token_v2`. This selects the authenticated GraphQL client.

**Keep cookie files private: they contain account credentials.** Authentication
does not guarantee access to every account or post.

```sh
# User posts
./reddit_clawler user spez --category new --cookies ./cookies.txt

# Subreddit posts
./reddit_clawler subreddit redpandas --category top --timeframe hour --cookies ./cookies.txt

# Search
./reddit_clawler search olympics --category top --timeframe hour --cookies ./cookies.txt
```

Downloads go to `output/{subcommand}/{value}` by default. Use `-o` to change the
output directory, `--limit 1 --skip` to test fetching without downloading, or
`--help` for all options.

### Archive lookups

Add Arctic Shift with `--sources reddit,arctic-shift`, or use `--sources arctic-shift`
for archive-only crawling. Archives require `--category new` and no Reddit cookies.

```sh
# Supplement Reddit with archived posts
./reddit_clawler user spez --category new --cookies ./cookies.txt --sources reddit,arctic-shift

# Archive-only lookup, no cookies needed
./reddit_clawler user spez --category new --sources arctic-shift

# Archive keyword searches require a subreddit
./reddit_clawler search olympics --category new --sources arctic-shift \
  --archive-subreddit sports
```

`--external-limit N` caps archive pages (100 posts each, unlimited by default, 0 to
skip). `--limit` only caps Reddit pages. Duplicate posts are downloaded once.
See [development.md](development.md) for pagination and retry details.

Reddit's [profile-visibility controls](https://redditinc.com/news/redditors-can-now-curate-their-profiles-and-choose-what-they-want-to-share)
let accounts hide all or selected communities' posts and comments from their
profile. Hidden profile history is not the same as deleted or private posts, and
cookies do not override those settings. Arctic Shift may retain previously public
submissions missing from a current profile, including deleted or suspended
accounts, but coverage is incomplete. It does not grant access to private content
or restore deleted media. Respect account privacy choices when using archived data.

## Features

### Providers (these are the most common I found):

- [x] Reddit Media
- [x] Imgur Media
- [x] YouTube Videos
- [x] Redgifs Videos

### Caching

Each output folder's `cache.json` tracks successful downloads and missing media
(HTTP 404/410 or Imgur's deleted-media HTML response). These are skipped on later
runs; `--force` retries them. Changed missing-media URLs and temporary failures
remain retryable.

### File format

By default it will prefer `mp4` over `gif`, if available.

## Development

See [development.md](development.md) for HTTP transport, authentication, and
rate-limiting details.

Building the HTTP transport requires a C/C++ compiler, CMake, Perl, and libclang
for its BoringSSL backend. On Debian/Ubuntu, install them with:

```sh
sudo apt-get install build-essential cmake perl pkg-config libclang-dev
```

You can use the `--skip` flag to skip the download process:

```sh
cargo run --locked -- user spez --category new --cookies ./cookies.txt --skip
```

You can use the `--mock` flag to provide a mock file for the responses of the Reddit client:

```sh
cargo run --locked -- user spez --category new --mock ./tests/mocks/reddit/submitted_response/reddit_video.json
```

## License

Reddit Clawler is licensed under the GNU General Public License v3.0. See the LICENSE file for details.
