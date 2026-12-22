# Keeping the licenses right

- **A crate added, removed or updated:** run
  `cargo about generate --locked --workspace -o LICENSES/Rust-crates.md about.hbs`
  (`cargo install cargo-about --features cli`) and commit the result.
  `about.toml` lists the licenses that are fine. If one isn't on the list, look
  at it before adding it.
- **A font added:** its folder in `data/fonts/` gets the license file from the
  same release, and `meson.build` and `ATTRIBUTIONS.md` a line each.
- **An icon added:** take it from Phosphor 2.0.8 and it is covered. Anything
  else needs an entry in `ATTRIBUTIONS.md` and its license text.
- **Code taken from elsewhere:** keep its copyright line at the top of the file.
  Never change the lines in `LICENSE` and `LICENSES/` that name other people.
