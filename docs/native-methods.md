# Native / engine methods in Enforce Script (research)

**Date:** 2026-12-19
**Context:** feedback reports `2026-12-16-hover-native-methods-no-info.md`,
`2026-12-16-native-method-signatures-missing.md`, and discussion "какие есть найтивы"
(what native methods exist and whether LSP needs a separate stub list).

## TL;DR

1. **Script-visible native APIs are declared in vanilla scripts via `proto ...`** —
   they are not absent from the script sources. The two feedback examples that looked
   "C++-only" (`CallLater`, `GetCallQueue`) are in fact declared in scripts:
   `2_gamelib/tools.c:61` and `3_game/global/game.c:1550`.
2. With the current build, hover/goto resolves them (including the `CallLater(Init, ...)`
   function-reference callback) as long as the vanilla dependency root is indexed.
3. **A separate bundled stub list of engine natives is not needed**: a C++ method that is
   not declared in any script cannot be called from script in the first place. Remaining
   gaps are parser/semantic edge cases on the vanilla `proto` declarations, not missing
   native metadata.
4. Found one real parser gap affecting a native declaration:
   `1_core/proto/enwidgets.c:275` — `proto native void SetUV(float uv[4][2]);`
   (2D fixed-size array parameter) → `Expected ')'`.

## Inventory of native declarations (vanilla scripts)

Scanned all 3056 `.c`/`.h` files under the DayZ scripts root:

- **143 files** contain `proto` declaration lines
- **3733** `proto` declaration lines total

By top-level directory:

| Directory | `proto` decl lines |
|---|---:|
| `3_game` | 2336 |
| `1_core` | 1068 |
| `4_world` | 204 |
| `2_gamelib` | 125 |

Modifier-prefix variants seen in vanilla code:

| Prefix pattern | Count |
|---|---:|
| `proto native` | 2625 |
| `proto` | 429 |
| `static proto` | 162 |
| `proto external` | 132 |
| `proto static` | 98 |
| `static proto native` | 92 |
| `proto native external` | 56 |
| `proto native owned` | 47 |
| `proto native static` | 25 |
| `proto static native` | 14 |
| `proto owned` | 13 |
| `private proto` | 13 |
| `private proto native` | 5 |
| `proto volatile` | 6 |
| `proto native owned` (extra spacing) | 3 |
| `proto protected native` | 1 |
| `proto external static` / `proto external volatile` / `proto volatile native` | 1 each |

The parser accepts these soft-modifier combinations (the earlier
`proto external static` parse failure in `enscript.c` is fixed).

## Feedback examples — where they actually live

| Member | Declaration |
|---|---|
| `GetPlayers` | `3_game/global/game.c:945` — `proto native void GetPlayers( out array<Man> players );` |
| `CallLater` | `2_gamelib/tools.c:61` — `proto void CallLater(func fn, int delay = 0, bool repeat = false, void param1 = NULL, ...);` |
| `GetCallQueue` | `3_game/global/game.c:1550` — `ScriptCallQueue GetCallQueue(int call_category) {}` (regular script method, not `proto`) |
| `string.ToLower` | `1_core/proto/enstring.c:171` — `proto int ToLower();` |
| `Class.IsInherited` | `1_core/proto/enscript.c:23` — `proto native external bool IsInherited(typename type);` |
| `Widget.Show` | `1_core/proto/enwidgets.c:125` — `proto native void Show(bool show, bool immedUpdate = true);` |
| `EntityAI.IsSetForDeletion` | `3_game/entities/entityai.c:812` — regular script method (not `proto`) |

Verified with the deployed binary (`--profile server`) on
`dayz-devaliada/src/mods/OneShotDevaliada/4_World/OSD_QuestModule.c`:

```text
GetCallQueue → (method) GetCallQueue(int call_category): Class("ScriptCallQueue")
CallLater    → (method) CallLater(func fn, int delay = 0, bool repeat = false,
                                   void param1, ... void param9): Primitive("void")
GetPlayers   → (method) GetPlayers(out array<Man> players): Primitive("void")
Init         → (method) Init(): Primitive("void")   // in CallLater(Init, ...)
```

## Verified gaps on vanilla proto files

Ran diagnostics over all 141 vanilla files containing `proto` declarations. Most files
are clean; the findings relevant to native support:

1. **2D fixed-size array parameter (parser gap)** —
   `1_core/proto/enwidgets.c:275`:

   ```c
   proto native void SetUV(float uv[4][2]);
   ```

   LSP: `ERROR 275: Expected ')' at line 275`.
   This is the only such declaration in vanilla. Fix: support `type name[N][M]`
   in parameter parsing (and carry it into the index signature).

2. **`bool`/`int` return mismatch on script functions in proto files** —
   `enwidgets.c:616` (`VideoWidget.Play` returns `IsPlaying()`), `enmath.c:75`
   (`RandomBool` returns `RandomIntInclusive`), `enprofiler.c:126/140/154`,
   `object.c:1341`, `entityai.c:123` etc.: LSP emits `Incompatible return type`,
   but vanilla compiles this. Enforce treats `int`/`bool` interchangeable in these
   contexts — the conservative type checker should accept it.

3. **`typedef` + `class` with the same name is legal in Enforce** —
   `SurfaceInfo`, `Physics`, `vobject`, `BaseContainer`, `Material`, etc. LSP reports
   `Symbol '<X>' already defined ... duplicate`. For type compatibility, alias/class
   pairs should not be reported as duplicate declarations.

4. **`TStringArray`/`array<string>` and similar typedef aliases in type compatibility** —
   e.g. `entityai.c` returns `array<string>` where return type is `TStringArray`
   (typedef of `array<string>`), producing `Incompatible return type`. Type checking
   should resolve typedef aliases before comparing types.

5. **Unrelated vanilla syntax quirks** (not native-specific, low priority):
   `ammotypes.c` extra `>` in `map<..., ref X>>`; `game.c:507` and
   `itemoptics.c:5` missing `;`; malformed comments/guards in `enworld.c` and
   `1_core/physics/*.c`.

## Recommendation

- **Do not add a separate engine-native stub list**; the script `proto` declarations
  are the complete source of truth and are already indexed via dependency roots.
- Fix the 2D array parameter parser gap (`SetUV`), and add a regression test parsing
  all vanilla `1_core/proto/*.c` files.
- Status of the semantic findings: `bool`/`int` interchangeability and typedef alias
  resolution (`TStringArray` ↔ `array<string>`, `type_aliases` in the index) are
  implemented in the type checker. The 2D array parameter parser gap remains.
