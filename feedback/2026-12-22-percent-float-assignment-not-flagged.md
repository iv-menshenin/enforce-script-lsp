# `%` в присваивании во `float` — LSP молчит, компилятор DayZ падает `Unknown operator '%'`

- **Дата**: 2026-12-22
- **Источник**: краш сервера при старте после доработки `Hearthside` (боты Expansion), лог
  `crash_2026-12-22_07-17-55.log` / `script_2026-12-22_07-17-55.log`
- **Команда LSP**: `diagnostics` (`--profile server`, с `EXPANSIONMODAI` и без; также client) — `0 errors, 0 warnings`
- **Severity**: error (движковый компилятор)

## Симптом

Код в `HearthsideIndoorHeating.c`:

```c
int botId = player.GetID();
float phase = 0.0;
if (botId > 0)
    phase = botId % 60;
```

`diagnostics` по всем профилям — `0 errors, 0 warnings`; AddonBuilder — `Build Successful`.
При старте сервера:

```
SCRIPT (E): @"hearthside/4_World/hearthsideindoorheating.c,396": Unknown operator '%'
SCRIPT (E): Can't compile "World" script module!
SCRIPT (E): Failed to load entities script!
...
Virtual Machine Exception: NULL pointer to instance (EntityAIType::InitConstructionDataTypeHolder)
Unhandled exception → crash
```

`%` в ванильном коде используется (например, `timeconversions.c:70`, `playerbase.c:1966`),
но только в int-контексте (`int`/сравнение). В присваивании результата во `float` компилятор
DayZ `%` не принимает. Замена — `phase = Math.ModFloat((float)botId, 60.0);`.

## Причина пропуска в LSP

- `src/parser.rs` (`parse_factor`) разбирает `TokenType::Percent` как обычный бинарный оператор;
- `src/semantic.rs` (`expr_type_ref`, ветка `"-" | "*" | "/" | "%"`) типизирует его как
  числовой (`int`/`float`); для `int % int` возвращается `int`, `types_compatible` разрешает
  `int` → `float`;
- `src/lint.rs` не проверяет ограничения операторов движка (есть только набор правил для
  `+`/`&&`/`||`, ternary, `ToLower` в конкатенации, reserved names, `array.Remove` и т.п.).

То есть LSP не моделирует контекстно-зависимую проверку операторов компилятором DayZ, а его
собственный type-checker считает конструкцию валидной. Это ограничение «LSP не компилятор»,
как и с `ToType()` на строковом литерале.

## Ожидаемое правило (по возможности)

Диагностика (ERROR или хотя бы WARNING) для бинарного `%` / арифметики, если:
- результат `%` присваивается в `float`-переменную/поле или возвращается из `float`-функции
  (и/или один из операндов `float`), с подсказкой
  `Use Math.ModFloat(x, y) — engine compiler rejects '%' with float target/operand`.

Нужно откалибровать на изолированном сервере: подтвердить, что именно связка `%` + `float`
(назначение или операнд) даёт `Unknown operator '%'`, а `int x = a % b;` компилируется.
Пока правило не добавлено — в `dayz-devaliada/docs/codeguide.md` зафиксировано: «не
использовать `%` в float-контексте; применять `Math.ModFloat`».

## Что будет выполнено (план исправления)

| # | Что | Файлы | Статус |
|---|---|---|---|
| 1 | `%`: операнд не `int`/`bool` (float/vector/string) → ERROR `Unknown operator '%'`; `%` в `float`-контексте (initializer/assignment/return/arg) → ERROR `Unknown operator '%'` с подсказкой `Math.ModFloat(x, y)`; `%=` — syntax error (закрепить тестом) | `src/semantic.rs` + unit-тесты | ✅ |
| 2 | Выровнять смежные правила по калибровке (`vector[i]` compound/`++`, `v[3]`, ICE compound, унарный `+`, `&&/||`/сравнения/битовые/контекстные конверсии) | `src/semantic.rs` | ✅ |
| 3 | E2E на pre-fix `HearthsideIndoorHeating.c:396` (client/server), регрессия `dayz-devaliada`, документация, деплой | `feedback/*`, `docs/*`, `README.md`/`AGENTS.md` | ✅ |

Калибровка, подтвердившая правило: `docs/research/operator-matrix-2026-12-22/README.md`
(полные матрицы — `summary.md`).

## Минимальное воспроизведение

- `dayz-devaliada/src/mods/hearthside/4_World/HearthsideIndoorHeating.c:396`
  (было `phase = botId % 60;`, исправлено на `Math.ModFloat((float)botId, 60.0)`).
- Серверный лог `profiles-mods-free/script_2026-12-22_07-17-55.log:40`.

## Что сделано и как работает (2026-12-22)

| Область | Реализация (`src/semantic.rs`, если не указано иное) |
|---|---|
| `%` — операнды | `binary_operand_info`/`binary_operand_error_message`: валидны только `int`/`bool`; float-операнд → ERROR `Unknown operator '%': '%' does not support float operands; use Math.ModFloat(x, y) at line N`; vector/string → `Unknown operator '%': '%' is only supported for int/bool operands at line N`; неизвестные/непримитивные типы молчат |
| `%` — float-контекст | `expression_context_outcome` в 5 точках контекста (инициализатор поля/локальной, присваивание `=`, `return`, аргумент вызова): валидный `%` в `float`-контексте → ERROR `Unknown operator '%': engine compiler rejects '%' in float context. Use Math.ModFloat(x, y) at line N`; в `int`/`bool`/`vector`-контекстах (vector → `Z`) — OK; в `string` — обычная `Incompatible`; операндная ошибка не дублируется контекстной |
| `%=` | остаётся parse error (лексер/парсер не поддерживают оператор); закреплено тестом `test_percent_assign_is_parse_error` |
| Смежные правила по калибровке | W2 `vector[i]` (компонента `float`, `v[i] op=`/`++/--` → ERROR, константный OOB, только `float`-контекст); W3 compound/ICE 11363; W4 унарные (`-string` Bad type, `~` illegal в F/V/S, `+x` parse error); W5 матрица операторов/контекстов (`& | ^ << >>`, сравнения, `&&/||`, `+ - * /`, `bool`-арифметика, `string+X`, `vector`-контексты); `parser.rs`: C-массивы `vector arr[N]` → `TypeRef::Array` (не путаются со скалярным `vector`) |
| Тесты | **360 passed, 0 failed, 1 ignored** (+59 unit-тестов: `test_percent_*`, `test_vector_*`, `test_compound_*`, `test_unary_*/test_tilde_*`, `test_w5_*`); `analyze_errors` проверяет и parse-ошибки |
| E2E | pre-fix `HearthsideIndoorHeating.c:396` (server, новый бинарник) → ERROR L396 с подсказкой `Math.ModFloat(x, y)` (старый — 0); текущий файл (с `Math.ModFloat`) — 0; old-vs-new по всем 383 `.c` `dayz-devaliada`: client 63→63, server 65→65 (added 0 / removed 0); `vector arr[N]`-фикстуры чистые |
| Ревью | `dayz-reviewer`: 0 критичных / 5 важных / 8 косметических; важные исправлены (раздельные тексты `%`, единый разбор операндов, быстрый путь контекста, compound только на простых lvalue, строгий тест-хелпер) |
| Деплой | `/opt/enf-lsp/enforce-script-lsp` sha256 `183f6d2789e4a3b3ea6c94d51fccaff460f53bae4ecb50ffd90cf04dbc026f9e`; старый процесс `--stdio` перезапущен |

Полная калибровка и матрицы: `docs/research/operator-matrix-2026-12-22/README.md`
(+ `summary.md`, `w5-contexts-summary.md`).
