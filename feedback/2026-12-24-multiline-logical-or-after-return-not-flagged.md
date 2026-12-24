# Перенос строки перед `||`/`&&` после `return` не диагностируется LSP (компилятор World падает)

- **Дата**: 2026-12-24
- **Источник**: `dayz-devaliada`, `src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c:165-168` (оркестратор)
- **Команда LSP**: `diagnostics` (client и server) → `0 errors, 0 warnings`
- **Severity**: critical (пропущена ошибка парсера Enforce → `Can't compile "World" script module!` → краш сервера)

## Симптом

Код:

```c
static bool ActionAllowsClassFilter(string actionName)
{
    return actionName == OSD_ACTION_NAME_EAT
        || actionName == OSD_ACTION_NAME_DRINK
        || actionName == OSD_ACTION_NAME_USE_MEDICINE
        || actionName == OSD_ACTION_NAME_BURY;
}
```

`lsp_query.py diagnostics` (client/server) для файла давал `0 errors, 0 warnings`.
При запуске сервера `script_2026-12-24_16-11-34.log` / `crash_*.log`:

```
SCRIPT (W): @"OneShotDevaliada/4_World/osd_objectivedispatch.c,165": Missing ';' at the end of line
SCRIPT (W): @"OneShotDevaliada/4_World/osd_objectivedispatch.c,165": FIX-ME: Syntax error
SCRIPT (W): @"OneShotDevaliada/4_World/osd_objectivedispatch.c,166": Broken expression (missing ';'?)
SCRIPT (W): @"OneShotDevaliada/4_World/osd_objectivedispatch.c,167": Broken expression (missing ';'?)
SCRIPT (W): @"OneShotDevaliada/4_World/osd_objectivedispatch.c,168": Broken expression (missing ';'?)
SCRIPT (E): @"OneShotDevaliada/4_World/osd_objectivedispatch.c,166": Unknown type '||'
Can't compile "World" script module!
```

Дальше — каскад (`Failed to load entities script!`, NULL pointer в `EntityAIType`, `Unhandled exception`).

## Причина

Enforce-компилятор считает перевод строки концом инструкции/выражения: после `return <expr>`
на следующей строке ведущий `||` (и, по всей видимости, `&&`) не является продолжением
предыдущего выражения — парсер движка ждёт `;` в конце строки 165 и затем падает на `||`
как на тип/оператор. LSP-парсер (Rust) трактует перевод строки как обычный whitespace и
собирает `a || b || c` в одно выражение, поэтому синтаксическая ошибка не возникает и
`diagnostics` молчит.

## Ожидание

- LSP должен либо парсить `||`/`&&` в начале новой строки так же, как компилятор Enforce
  (ошибка `Missing ';'`/`Unexpected '||'`), либо выдавать диагностику
  `Leading '||'/'&&' on a new line is not valid in Enforce (newline terminates expression);
  move operator to previous line, wrap in parentheses, or use if-chain` в обоих профилях.
- Проверить также `&&`, смешанные `||`/`&&` и варианты в скобках/после открывающей скобки
  (`return (a\n || b);`) на реальном компиляторе, чтобы правило не давало ложных
  срабатываний на допустимых переносах.

## Обход в коде

Использовать цепочку `if (...)` (как в `IsKnownActionName`) или оставить оператор на
предыдущей строке / обернуть выражение в скобки (проверить компилятором).

## Минимальное воспроизведение

```bash
# файл: src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c:165-168
python3 /opt/enf-lsp/lsp_query.py --root /home/devalio/dayz/Work/dayz-devaliada --profile server diagnostics src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c
# → 0 errors (а компилятор DayZ: Unknown type '||')
```

## Что сделано (2026-12-24)

- **Калибровка на DayZServer 1.30 (40 кейсов)**: newline действительно завершает выражение
  в Enforce, причём не только leading `||`/`&&` (исходный кейс), но и **trailing**
  (`return a ||\n b;`), и варианты в скобках (`return (a\n || b);`, `if (a\n && b)`),
  и ведущие `+`/`==`. Обход «оператор на предыдущей строке» из раздела выше **не работает**
  на этом компиляторе — корректно держать всё выражение на одной строке или использовать
  цепочку `if`. Переносы после `(`/`,` в списках аргументов при этом допустимы.
  Детали: [`docs/research/enforce-expression-newline-calibration.md`](../docs/research/enforce-expression-newline-calibration.md).
- **LSP:** добавлено lint-правило `line-break-around-logical-operator` (ERROR) в
  `src/lint.rs`: `||`/`&&` в начале новой строки (`Leading '||' on a new line...`) и в конце
  строки перед переносом (`Trailing '||' before a line break...`), комментарии пропускаются;
  многострочные вызовы после `(`/`,` не флагуются. Парсер/индекс не менялись.
- **Проверка:** Rust 473 passed, 0 failed, 1 ignored; Python 59 OK; E2E-фикстура
  `Bad.c` → ERROR на строках 6/7/11 в обоих профилях, `Good.c` (многострочный вызов) → 0;
  регресс old-vs-new по 4 репозиториям (client+server) — added 0/removed 0, PASS;
  `OSD_ObjectiveDispatch.c` (уже исправлен на цепочку `if`) — 0 errors.
- **Деплой:** `/opt/enf-lsp/enforce-script-lsp` sha256 `cb6e4c56d41448b9c697800f1f6efe191d818e09b38959157579474c11801199`.
