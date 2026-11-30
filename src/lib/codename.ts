// A tiny adjective-noun codename generator, used to name git worktrees (and
// their branches) something memorable instead of "agent-7": e.g. "amber-harbor",
// "quiet-thicket". Curated wordlists of real-sounding, non-person words so a
// name is always pronounceable and never a slur or a real human name. Output is
// lowercase and hyphen-joined.

const ADJECTIVES = [
  "amber",
  "azure",
  "brisk",
  "calm",
  "clever",
  "crimson",
  "dapper",
  "dusky",
  "eager",
  "fabled",
  "gentle",
  "golden",
  "hazel",
  "ivory",
  "jolly",
  "keen",
  "lively",
  "mellow",
  "nimble",
  "olive",
  "placid",
  "quiet",
  "rustic",
  "scarlet",
  "silver",
  "spry",
  "sunny",
  "teal",
  "velvet",
  "wistful",
];

const NOUNS = [
  "harbor",
  "thicket",
  "meadow",
  "canyon",
  "lagoon",
  "ridge",
  "willow",
  "cedar",
  "ember",
  "delta",
  "fjord",
  "glade",
  "grotto",
  "haven",
  "isle",
  "knoll",
  "lantern",
  "marsh",
  "orchard",
  "prairie",
  "quarry",
  "reef",
  "summit",
  "tundra",
  "vale",
  "wharf",
  "beacon",
  "cove",
  "dune",
  "garden",
];

function pick<T>(list: T[]): T {
  return list[Math.floor(Math.random() * list.length)];
}

/** A fresh adjective-noun slug, e.g. "amber-harbor". Lowercase, hyphenated. */
export function codename(): string {
  return `${pick(ADJECTIVES)}-${pick(NOUNS)}`;
}
