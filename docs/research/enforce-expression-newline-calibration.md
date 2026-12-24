# Калибровка переносов строк в выражениях Enforce (DayZServer 1.30)

**Дата:** 2026-12-24 · **Движок:** DayZServer 1.30.164484.93 (Linux) ·
**Исходный фидбэк:** [`feedback/2026-12-24-multiline-logical-or-after-return-not-flagged.md`](../../feedback/2026-12-24-multiline-logical-or-after-return-not-flagged.md)

## Методика

- Изолированный `DayZServer` (свой `calib.cfg`/`profiles`, порт `2047`, `instanceId=78`,
  `verifySignatures=0`, `-mod=@CalibTmp`, `ulimit -c 0`); рабочий сервер 2302 не трогались.
- 40 кейсов, по одному файлу `CalibCaseNN.c` в тестовом PBO-моде; каждый кейс запускался
  отдельно (упавший кейс останавливает компиляцию World-модуля), ошибки читались из
  `server.out`/`script_*.log`.
- Артефакты прогона: `/tmp/opencode/calib-multiline-20261224/` (`results1.txt` — кейсы 1–20,
  `results2.txt` — кейсы 21–40; PBO собирался Python-writer'ом из AddonBuilder-заготовки).

## Результаты

| Кейс | Код (суть) | Компилятор |
|---|---|---|
| 01 | `return a\n || b;` | ERR: `Missing ';'` (3), `Unknown type '\|\|'` (4) |
| 02 | `return a\n && b;` | ERR: `Missing ';'` (3), `Unknown type '&&'` (4) |
| 03 | `return (a\n || b);` | ERR: `Unmatched brackets` / `Invalid statement ')'` |
| 04 | `if (a\n || b)` | ERR: `Expected ')'`, `Invalid statement ')'` |
| 05 | `if (a\n && b)` | ERR (как 04) |
| 06 | `bool r = a\n || b;` | ERR: `Missing ';'`, `Unknown type '\|\|'` |
| 07 | `bool r = (a\n || b);` | ERR: `Unmatched brackets` / `Invalid statement ')'` |
| 08 | `Check(a\n || b)` | ERR: `Expected ',' or ')'` / `Invalid statement ')'` |
| 09 | `return a \|\|\n b;` (оператор в конце строки) | ERR: `Syntax error` (3), `Missing ';'` (3) |
| 10 | `return x\n + y;` | ERR: `Unknown type '+'` |
| 11 | `return a\n == b;` | ERR: `Unknown type '=='` |
| 12 | комментарий между `return a` и `|| b` | ERR (как 01, строка `||`) |
| 13 | цепочка `return a\n || b\n || c;` | ERR: каждая leading-строка `Unknown type '\|\|'` |
| 14 | mixed `return a\n || b\n && a;` | ERR: `\|\|`, затем `&&` |
| 15 | `r = a\n || b;` | ERR: `Missing ';'`, `Unknown type '\|\|'` |
| 16 | `return (\n a\n || b\n);` | ERR: `Missing ';'` (4), `Invalid statement ')'` |
| 17 | `return a &&\n b;` (оператор в конце строки) | ERR: `Syntax error` (3), `Missing ';'` (3) |
| 18 | `if ((a\n || b))` | ERR: `Unmatched brackets`, `Syntax error` |
| 19 | `return (a\n && b);` | ERR (как 03) |
| 20 | `return (x\n + y);` | ERR: `Unmatched brackets` / `Invalid statement ')'` |
| 21 | `if (a \|\|\n b)` | ERR: `Syntax error`, `Expected ')', not a '\|\|'` |
| 22 | `if (a &&\n b)` | ERR: `Syntax error`, `Expected ')', not a '&&'` |
| 23 | `bool r = a \|\|\n b;` | ERR: `Syntax error`, `Missing ';'` |
| 24 | `return (a \|\|\n b);` | ERR: `Syntax error`, `Unmatched brackets`, `Invalid statement ')'` |
| 25 | `Check2(a,\n b);` | **OK** (compiled) |
| 26 | `Check(\n a);` | **OK** (compiled) |
| 27 | `return a \|\| b\n ;` (перенос перед `;`) | compiled=true, но W `Missing ';'` + `FIX-ME: Syntax error` |
| 28 | `return (a &&\n b);` | ERR |
| 29 | `Check2(a,\n b \|\| a);` (оператор внутри строки аргумента) | **OK** |
| 30 | `if (a\n )` (перенос перед `)`) | ERR: `Expected ')'`, `Invalid statement ')'` |
| 31 | `bool r = (a \|\|\n b);` | ERR |
| 32 | `r = a &&\n b;` | ERR: `Syntax error` (4), `Missing ';'` |
| 33 | `if (\n a \|\| b)` | **OK** (compiled) |
| 34 | `return (a \|\| b\n );` | ERR: `Unmatched brackets` (3), `Invalid statement ')'` |
| 35 | `return a \|\| b;` | **OK** |
| 36 | `Check2(\n a,\n b);` | **OK** |
| 37 | `if (x +\n y > 0)` | ERR: `Syntax error`, `Expected ')', not a '+'` |
| 38 | `return a\n ? a : b;` | ERR (тернарник всё равно запрещён) |
| 39 | `Check(a \|\|\n b)` | ERR: `Syntax error`, `Expected ',' or ')'` |
| 40 | `bool r = (\n a \|\| b\n);` | ERR: `Broken expression`, `Invalid statement ')'` |

## Выводы

1. **Newline завершает выражение** в Enforce: переносить `||`/`&&` нельзя ни в начало
   новой строки (leading), ни в конец предыдущей (trailing), и **скобки не помогают**
   (`return (a\n || b);`, `if (a\n || b)`, `return (a ||\n b);` — ошибки компиляции).
2. Следствие: исходный фидбэк прав в симптоме, но предложенный там обход «оператор на
   предыдущей строке» **не работает**; корректный обход — всё выражение на одной строке
   или цепочка `if`.
3. **Разрешены** переносы списков аргументов после `(` и `,` (случаи 25, 26, 29, 33, 36) —
   каждый аргумент/выражение при этом остаётся на одной строке; ванильные многострочные
   вызовы (`Math.Lerp(\n ...,\n ... )`) подтверждают это.
4. Ведущие `+`/`==` и trailing `+` тоже ломают компиляцию, но текущее LSP-правило
   (`line-break-around-logical-operator`) намеренно ограничено `||`/`&&`, чтобы не давать
   ложных срабатываний на унарных операторах/шаблонах/инициализаторах.
5. LSP-парсер остаётся толерантным (newline = whitespace); диагностика — lint-правило
   `line-break-around-logical-operator` (ERROR) в `src/lint.rs`, отдельно для leading и
   trailing, с пропуском комментариев и meta-токенов.
