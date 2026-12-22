# Third-party skills

Unmodified copies, pinned to one commit each. How to use them in Bobr: `AGENTS.md`, "Working skills".

| Skill | Source | Commit | License |
| --- | --- | --- | --- |
| `caveman` | https://github.com/JuliusBrussee/caveman, `skills/caveman/` | `c5fea1e0b4f1a619f1c92f0ca5faa78d746bff97` | Apache-2.0 |
| `ponytail` | https://github.com/DietrichGebert/ponytail, `skills/ponytail/` | `c01848810e995f356b91dfcf5d1d24fa8c5dda67` | MIT |
| `rust-anything` | https://github.com/erkamyaman/rust-anything, `skills/rust-anything/` | `f7624f826d3d3d8c199a40bcca5436df407c47c6` | MIT |

Left out on purpose:

- Hooks, plugins, MCP servers and installers of all three repositories.
- `whole-app.md` and `new-app.md` of `rust-anything` (they replace the whole application or start a new one), and its language files other than Java. Links to them in `SKILL.md` do not resolve here.

To update a skill: read the new text in full, check its license, replace the copy and the commit in one change with its own Linear issue. Do not load a skill from its upstream branch.
