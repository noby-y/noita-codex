# Noita Codex

This is a cross-platform Noita database builder and explorer for entities, components, and spells across vanilla game files and mods.

## Download
- Windows: [noita-codex.exe](https://github.com/noby-y/noita-codex/releases/latest/download/noita-codex.exe)
- Linux: [noita-codex.zip](https://github.com/noby-y/noita-codex/releases/latest/download/noita-codex-linux.zip)
  - run `install.sh` after unzipping the folder if you want to add Noita Codex to your desktop app list, otherwise just launch the app.

## Demo

<p align="center">
  <video src="./assets/demo.mp4" width="80%" controls></video>
</p>

## Overview
- **Vanilla & Mod databases**: Builds separate SQLite databases for unpacked vanilla `data/` and individual mods, merging them at runtime.
- **Entity Inheritance**: Resolves `<Base>` chains, child entities, and provides per-attribute definition source (`local`, `override`, `from <parent>`), with `comp_docs` hover tooltips.
- **Lua Spell Scanner**: Uses the `full_moon` Lua AST parser to extract spell metadata from the first spell-like lua table it finds. Records `c`/`shot_effects`/`global` modifiers, spawned projectiles, and `extra_entities`. Allows for component queries directly against entities created by spells.
- **Groups, Exports**: Save custom entity/spell groups and export query results as TSV, CSV, or Markdown tables.
- **Customization**: switch `common.csv` translations live, customize Base16 themes & keybindings (WIP)

## Query Language

Advanced Mode provides a multi-line search query editor with syntax highlighting and `comp_docs`-backed autocomplete.

### Boolean Logic & Lines
- **Operators** (uppercase): `()`, `NOT`, `AND`, `XOR`, `OR` (precedence: `()` > `NOT` > `AND` > `XOR` > `OR`).
- **Multi-line combining**: Each standalone line is implicitly wrapped in parentheses and joined using the active **Combine** mode (`AND`, `OR`, or `XOR`), unless an explicit binary operator or open parenthesis continues across lines.
```
ProjectileComponent: AND NOT
VelocityComponent:
```
^ `AND NOT` will take priority over the *combine* mode and will look for entities that do not have `VelocityComponent`.


### Comparisons & Smartcase
- **Operators**: `=`, `!=`, `<`, `<=`, `>`, `>=`, `has` (substring match).
- **Smartcase**: Matching is case-insensitive when the value is all lowercase, and case-sensitive if it contains any uppercase character.
- **Numbers & Empty Values**: Numeric values compare numerically (`>`, `<=`, `=`, etc.); `""` matches explicitly empty attributes (`attr = ""` / `attr != ""`).
- **Bare Text**: Unprefixed words or `"quoted phrases"` match names, display names, descriptions, keys/IDs, and tags.

### Wildcards (`*`)
Use `*` to match zero or more characters in component names, attribute names, spell scopes/keys, and comparison values (smartcase rules still apply):
- `*:_tags has liquid` — entities with **any** component whose `_tags` contains `liquid`.
- `ProjectileComponent:* has tiny.xml` — entities with `ProjectileComponent` where **any** attribute value contains `tiny.xml`.
- `ProjectileComponent:damage has 0.*1` — matches values containing a substring starting with `0.`, any characters in between, and ending with `1`.
- Partial patterns also work (e.g. `*Damage*:*`).

### Entities Queries
- **Entity fields**: `name:`, `display_name:`, `desc:` (or `description:`), `tag:`, `file:`, `from:` (default operator is `has`, or specify one like `tag: = boss`).
- **Duplicate Component presence**: `<ComponentName>:` (or `<ComponentName>#2:`) refers to 2 separate instances of the same component.
- **Component attributes**: `<ComponentName>:<attr> <op> <value>`, e.g., `ProjectileComponent:damage = 1
` (meta attributes `_enabled` and `_tags` are also queryable). Each queried attribute adds a sortable column to the results table.
- **Component instances (`#N`)**:
  - Pin conditions to the exact same component instance using `#1`, `#2`, etc. (e.g. `DamageModelComponent#1:hp > 10 AND DamageModelComponent#1:materials_that_damage has acid`).
  - Repeated unaliased `=` or `has` filters on the same `Component:attr` default to matching **distinct** component instances (e.g. `GameEffectComponent:effect = PROTECTION_FIRE AND GameEffectComponent:effect = PROTECTION_RADIOACTIVITY`).
- **Child components**: When *Match child components* is enabled, searching for a component also surfaces parent entities whose child entities own matching components.

Example (enemies with `> 100` HP, excluding bosses):

```text
DamageModelComponent:hp > 100
tag: has enemy AND NOT tag: boss
```

### Spells Queries
- **Spell fields**: `id:` (`action_id:`), `name:`, `display_name:`, `desc:` (`description:`), `type:`, `mana:`, `price:`, `max_uses:`, `extra_entity:`, `from:` (numeric fields default to `=`, text fields default to `has`).
- **Script & definition scopes**:
  - `c:<stat>`, `shot_effects:<stat>`, `global:<var>` - check touched stats by name (`c:fire_rate_wait`) or compare values with optional Lua op keywords (`add`, `mul`, `set`, `min`, `max`, `concat`), e.g. `c:fire_rate_wait <= add -5` or `c:damage_critical_chance = add`.
  - `spell:<key>`, `projectile:`, `effect:` - query spell properties, spawned projectile paths (`projectile: has spark`), and effect tags.
- **Spawned-entity components**: Standard `<ComponentName>[#N]:<attr> <op> <value>` predicates also work inside Spells queries to match components attached to projectiles or `extra_entities` created by each spell.

Example (projectile spells costing `<= 40` mana that reduce cast delay and spawn bouncing projectiles):

```text
type: projectile AND mana: <= 40
c:fire_rate_wait < add 0
ProjectileComponent:bounce_always = 1
```

## Build & Run
```bash
cd noita-codex
cargo run --release
```
