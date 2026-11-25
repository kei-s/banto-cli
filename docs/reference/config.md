# Config

The personal config is one TOML file. `bnt` reads only one of: `BANTO_CONFIG`, else
`$XDG_CONFIG_HOME/banto/config.toml`, else `~/.config/banto/config.toml`. Without the file every default applies.

A value comes from the environment first, then the config, then the default.

The keys, their meaning and their defaults are not copied here:

- `bnt help config` (the source of truth; `--json` for programs)
- `share/config.example.toml` (the template with comments; `bnt help config` prints a short version)
- `bnt help ask-rules` (the always-ask kinds that `[ask]` can remove)
- `bnt doctor` (the values it read, and NG with a line number for an unknown key)
