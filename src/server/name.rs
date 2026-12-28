//! Tunnel names: generating, validating and finding them in host names.

use std::net::IpAddr;

use rand::seq::IndexedRandom;

const ADJECTIVES: &[&str] = &[
    "afraid",
    "ancient",
    "angry",
    "average",
    "bad",
    "big",
    "bitter",
    "black",
    "blue",
    "brave",
    "breezy",
    "bright",
    "brown",
    "calm",
    "chatty",
    "chilly",
    "clever",
    "cold",
    "cowardly",
    "cuddly",
    "curly",
    "curvy",
    "dangerous",
    "dry",
    "dull",
    "empty",
    "evil",
    "fast",
    "fat",
    "fluffy",
    "foolish",
    "fresh",
    "friendly",
    "funny",
    "fuzzy",
    "gentle",
    "giant",
    "good",
    "great",
    "green",
    "grumpy",
    "happy",
    "hard",
    "heavy",
    "helpless",
    "honest",
    "horrible",
    "hot",
    "hungry",
    "itchy",
    "jolly",
    "kind",
    "lazy",
    "light",
    "little",
    "loud",
    "lovely",
    "lucky",
    "massive",
    "mean",
    "mighty",
    "modern",
    "moody",
    "nasty",
    "neat",
    "nervous",
    "new",
    "nice",
    "odd",
    "old",
    "orange",
    "ordinary",
    "perfect",
    "pink",
    "plastic",
    "polite",
    "popular",
    "pretty",
    "proud",
    "purple",
    "quick",
    "quiet",
    "rare",
    "red",
    "rotten",
    "rude",
    "selfish",
    "serious",
    "shaggy",
    "sharp",
    "short",
    "shy",
    "silent",
    "silly",
    "slimy",
    "slippery",
    "smart",
    "smooth",
    "soft",
    "sour",
    "spicy",
    "splendid",
    "spotty",
    "stale",
    "strange",
    "strong",
    "stupid",
    "sweet",
    "swift",
    "tall",
    "tame",
    "tasty",
    "tender",
    "terrible",
    "thin",
    "tidy",
    "tiny",
    "tough",
    "tricky",
    "ugly",
    "warm",
    "weak",
    "wet",
    "wicked",
    "wise",
    "witty",
    "wonderful",
    "yellow",
    "young",
];
const NOUNS: &[&str] = &[
    "ape",
    "baboon",
    "badger",
    "bat",
    "bear",
    "bird",
    "bobcat",
    "bulldog",
    "bullfrog",
    "cat",
    "catfish",
    "cheetah",
    "chicken",
    "chipmunk",
    "cobra",
    "cougar",
    "cow",
    "crab",
    "deer",
    "dingo",
    "dodo",
    "dog",
    "dolphin",
    "donkey",
    "dragon",
    "dragonfly",
    "duck",
    "eagle",
    "earwig",
    "eel",
    "elephant",
    "emu",
    "falcon",
    "fireant",
    "firefox",
    "fish",
    "fly",
    "fox",
    "frog",
    "gecko",
    "goat",
    "goose",
    "grasshopper",
    "horse",
    "hound",
    "husky",
    "impala",
    "insect",
    "jellyfish",
    "kangaroo",
    "ladybug",
    "liger",
    "lion",
    "lionfish",
    "lizard",
    "mayfly",
    "mole",
    "monkey",
    "moose",
    "moth",
    "mouse",
    "mule",
    "newt",
    "octopus",
    "otter",
    "owl",
    "panda",
    "panther",
    "parrot",
    "penguin",
    "pig",
    "puma",
    "pug",
    "quail",
    "rabbit",
    "rat",
    "rattlesnake",
    "robin",
    "seahorse",
    "sheep",
    "shrimp",
    "skunk",
    "sloth",
    "snail",
    "snake",
    "squid",
    "starfish",
    "stingray",
    "swan",
    "termite",
    "tiger",
    "treefrog",
    "turkey",
    "turtle",
    "vampirebat",
    "walrus",
    "warthog",
    "wasp",
    "wolverine",
    "wombat",
    "yak",
    "zebra",
];

pub(super) const RULES: &str = "Invalid subdomain. Subdomains must be lowercase and between 4 \
     and 63 alphanumeric characters.";

/// A readable random name like `heavy-puma-9`.
pub(super) fn random() -> String {
    let mut rng = rand::rng();
    let mut pick = |words: &[&'static str]| *words.choose(&mut rng).expect("list is not empty");
    let (adjective, noun) = (pick(ADJECTIVES), pick(NOUNS));
    format!("{adjective}-{noun}-{}", rand::random_range(0..100))
}

/// Whether `name` may be requested. It has to work as a DNS label.
pub(super) fn is_valid(name: &str) -> bool {
    (4..=63).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

/// Extract the tunnel name from a `Host` header. `None` means the server itself is addressed.
pub(super) fn from_host(host: &str, domain: Option<&str>) -> Option<String> {
    // Neither IPv6 literals nor IPv4 addresses have subdomains.
    if host.starts_with('[') {
        return None;
    }
    let host = host.split(':').next()?.trim_end_matches('.');
    if host.parse::<IpAddr>().is_ok() {
        return None;
    }
    let host = host.to_ascii_lowercase();
    let base = match domain {
        Some(domain) => domain,
        None => psl::domain_str(&host)?,
    };
    let name = host.strip_suffix(base)?.strip_suffix('.')?;
    (!name.is_empty()).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_names_are_valid() {
        for _ in 0..1000 {
            let name = random();
            assert!(is_valid(&name), "{name}");
        }
    }

    #[test]
    fn validates_names() {
        for name in ["abcd", "1234", "my-app", &"a".repeat(63)] {
            assert!(is_valid(name), "{name}");
        }
        for name in [
            "",
            "abc",
            "My-app",
            "-abc",
            "abc-",
            "a.bcd",
            "a_bcd",
            &"a".repeat(64),
        ] {
            assert!(!is_valid(name), "{name}");
        }
    }

    #[test]
    fn finds_names_below_a_registrable_domain() {
        let name = |host| from_host(host, None);
        assert_eq!(name("abc.example.com").as_deref(), Some("abc"));
        assert_eq!(name("ABC.Example.co.uk:80").as_deref(), Some("abc"));
        assert_eq!(name("abc.example.com.").as_deref(), Some("abc"));
        for host in [
            "example.com",
            "example.co.uk",
            "localhost:80",
            "10.0.0.1:80",
            "[::1]:80",
            "",
        ] {
            assert_eq!(name(host), None, "{host}");
        }
    }

    #[test]
    fn finds_names_below_a_configured_domain() {
        let name = |host| from_host(host, Some("lt.example.com"));
        assert_eq!(name("abc.lt.example.com:80").as_deref(), Some("abc"));
        for host in [
            "lt.example.com",
            "abclt.example.com",
            "abc.other.com",
            ".lt.example.com",
        ] {
            assert_eq!(name(host), None, "{host}");
        }
        assert_eq!(
            from_host("abc.localhost", Some("localhost")).as_deref(),
            Some("abc")
        );
    }
}
