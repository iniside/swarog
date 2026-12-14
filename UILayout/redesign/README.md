# Swarog Admin redesign mockups

Static HTML mockups for the redesigned admin portal. They exist to design the
panel contribution API, so every screen is assembled only from named panel
primitives contributed by modules (`assets/registry.js` holds the mock module
manifests).

Open `index.html` directly, or serve `UILayout/` (the pages load `../design-system/`) and open `/redesign/`:

```bash
python -m http.server 8765 --directory UILayout
```

Topbar controls (mockup only):

- **Show contributions** outlines every fragment with its module, extension
  point and primitive (`?annot=1`).
- **State** forces every contributed panel into loading / empty / error /
  stale / read-only / denied.
- Theme toggle (`?theme=light|dark`).

| Screen | File |
| --- | --- |
| Dashboard | `index.html` |
| Users / user detail | `users.html`, `user.html?u=aiko.tanaka&tab=repositories` |
| Lore repositories (Visibility column) / detail | `lore-repos.html`, `lore-repo.html?r=ashfall-game` |
| Lore repository Access tab, Visibility panel states | `lore-repo.html?r=ashfall-game&tab=access` plus `&vis=public`, `&vis=not-configured`, `&vis=missing`, `&vis=managed` |
| LoreHub permissions, locks, server, events, billing | `lore-*.html` |
| API keys (secret reveal: `?reveal=1`), mail, scheduler, config, audit, event plane | `apikeys.html`, `mail.html`, `scheduler.html`, `config.html`, `audit.html`, `events.html` |
| Tracker vocabulary (types, flags, priorities; viewer: `?viewer=1`; Busy banner: `?busy=1`; refusal messages panel) | `tracker-vocabulary.html`, `tracker-vocabulary.html?viewer=1`, `tracker-vocabulary.html?busy=1` |
| Economy | `economy.html` |
| Characters / character detail | `characters.html`, `character.html?c=<id>` |
| Groups / group detail (members, pending, raw record) | `groups.html`, `group.html?g=<id>` |
| Item catalog (Economy) | `items.html` |
| **Primitive catalog** (API driver) | `catalog.html` |
| Panel states gallery | `states.html` |

Fake data lives in `assets/data.js` and is shared by every screen (deployment
`emberline-prod`, studio Emberline, game Ashfall).

Styles and primitives come from the design system in `UILayout/design-system/`:
`tokens.css` (built from `tokens.json` by `build-tokens-css.py`),
`components/bundle.css` and `components/bundle.js`. `assets/boot.js` adds the
mockup-only theme, annotation and forced-state preferences. Change the design
system, not copies here.
