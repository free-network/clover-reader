# clover-reader

Freenet-based feed reader with private/public collections. Design: [DESIGN.md](DESIGN.md).

- Feed and page extraction lives in `clover-extract` (`~/clover-search`); sign-in is
  `viso-auth` (`~/viso-auth`); shared contracts in `~/freenet-shared`.
- Keep DESIGN.md in sync with the actual design: any change to formats, contracts,
  flows or decisions updates DESIGN.md in the same commit.
- Ask before new executive decisions; log accepted ones in DESIGN.md §11.
