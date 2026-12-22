# Single-run validation of batched matrix

Validation root: `/tmp/opencode/operators-matrix-validation-20261222-053349`
Matrix root: `/tmp/opencode/operators-matrix-20261222-051715`

Method: each selected case run alone in its own PBO + its own DayZServer launch (`--batch-size 1`), 4 parallel workers, same isolation (ports 2033–2036, instanceId 77–80, `shardId` pcts00..03, `kill -9` by PID). Match criteria: same `result_kind`; for OK — same `print_value`; for COMPILE-ERR — same `error_text` AND same source-code line content at the reported error line (line numbers differ between batch and single source, so content is compared).

## Итог

- Проверено одиночными прогонами: **244** (COMPILE-ERR: 198, OK: 46)
- Совпало: **242/244** (COMPILE-ERR: 198/198, OK: 44/46)
- Расхождений: **2**

- Среднее время одиночного запуска: COMPILE-ERR 6.18 с, OK 16.81 с

## По категориям

| category | checked | match | mismatch |
|---|---|---|---|
| `'~' : illegal on operands of type '<type>'` | 12 | 12 | 0 |
| `Bad type '<var>'` | 5 | 5 | 0 |
| `Can't condition to non numeric type` | 2 | 2 | 0 |
| `Can't find variable '<var>'` | 18 | 18 | 0 |
| `Incompatible parameter '<var>'` | 2 | 2 | 0 |
| `Incompatible parameter '@f...'` | 2 | 2 | 0 |
| `Incompatible parameter '@m...'` | 2 | 2 | 0 |
| `Incompatible parameter '@s...'` | 2 | 2 | 0 |
| `Incompatible parameter '@v...'` | 2 | 2 | 0 |
| `Index out of range (<n>) '<var>'` | 1 | 1 | 0 |
| `Internal compiler error (enf_scriptcompiler.cpp:11363)` | 30 | 30 | 0 |
| `OK` | 46 | 44 | 2 |
| `Operator '&=' not supported with array accessor [] (TODO)` | 2 | 2 | 0 |
| `Operator '*=' not supported with array accessor [] (TODO)` | 3 | 3 | 0 |
| `Operator '++' is not supported on temporary values (TODO)` | 1 | 1 | 0 |
| `Operator '+=' not supported with array accessor [] (TODO)` | 3 | 3 | 0 |
| `Operator '--' is not supported on temporary values (TODO)` | 1 | 1 | 0 |
| `Operator '-=' not supported with array accessor [] (TODO)` | 2 | 2 | 0 |
| `Operator '/=' not supported with array accessor [] (TODO)` | 2 | 2 | 0 |
| `Operator '<<=' not supported with array accessor [] (TODO)` | 2 | 2 | 0 |
| `Operator '>>=' not supported with array accessor [] (TODO)` | 2 | 2 | 0 |
| `Operator '^=' not supported with array accessor [] (TODO)` | 2 | 2 | 0 |
| `Operator '|=' not supported with array accessor [] (TODO)` | 2 | 2 | 0 |
| `Subscript out of range on variable <var>` | 1 | 1 | 0 |
| `Syntax error` | 52 | 52 | 0 |
| `Unknown operator '%'` | 2 | 2 | 0 |
| `Unknown operator '&'` | 2 | 2 | 0 |
| `Unknown operator '*'` | 10 | 10 | 0 |
| `Unknown operator '-'` | 10 | 10 | 0 |
| `Unknown operator '/'` | 13 | 13 | 0 |
| `Unknown operator '<<'` | 2 | 2 | 0 |
| `Unknown operator '>>'` | 2 | 2 | 0 |
| `Unknown operator '^'` | 2 | 2 | 0 |
| `Unknown operator '|'` | 2 | 2 | 0 |

## Расхождения

| id | category | expr | ctx | batched_kind | single_kind | batched_error | single_error | batched_value | single_value | detail |
|---|---|---|---|---|---|---|---|---|---|---|
| C0046 | OK | `~va` | int | OK | OK | `` | `` | `-786210761` | `-1014169001` | value: batch='-786210761' single='-1014169001' |
| C0051 | OK | `~sa` | int | OK | OK | `` | `` | `-1820102185` | `-418020577` | value: batch='-1820102185' single='-418020577' |

**Анализ расхождений:** оба расхождения — только `print_value` в `~va`/`~sa` (C0046/C0051), `result_kind=OK` совпадает. Это недетерминированное UB: `~` на `vector`/`string` трактует указатель/память как int (значения меняются от запуска к запуску). Для подтверждения выполнены доп. одиночные повторы (`extra/`, `*_R2`/`*_R3`): см. таблицу ниже. Все 12 ошибок `~` и все 5 остальных OK-кейсов `~` совпали с батчем; компиляционная классификация (`COMPILE-ERR`/`OK`) не затронута: **198/198 проверенных COMPILE-ERR совпали** (kind+text+строка исходника).

### Доп. проверка `~` (все 20 кейсов + повторы)

| expr | batched | single #1 | single #2 | single #3 | вывод |
|---|---|---|---|---|---|
| `~fa` | `-1089470465` | `-1089470465` | `-1089470465` | `-1089470465` | детерминировано (совпало) |
| `~va` | `-786210761` | `-1014169001` | `-904867049` | `-904241849` | NONDET-UB (значения разные; kind=OK везде) |
| `~sa` | `-1820102185` | `-418020577` | `-550784225` | `93307679` | NONDET-UB (значения разные; kind=OK везде) |

Недостающие 5 OK-кейсов `~` (`~float/~bool/~vector/~string` в ctx `bool`, `~bool` в ctx `int`) также прогнаны одиночно и добавлены в `validation.tsv` — все совпали с батчем.

## Выборка

Selection details: `selection.txt`. Полный построчный результат: `results/validation.tsv`.
Категории с ≤15 вхождениями (и все перечисленные редкие/особые категории: `Bad type`, `Can't find variable`, `Operator ... not supported with temporary values`, `Index out of range`, `Subscript out of range`, `'~' : illegal`, `Internal compiler error`, `Syntax error`, `Operator ... array accessor`) проверены целиком; остальные категории — случайная выборка ≥2 (seed 20261222; `Incompatible parameter` разбит на подкатегории `@f/@m/@s/@v/<var>`).
