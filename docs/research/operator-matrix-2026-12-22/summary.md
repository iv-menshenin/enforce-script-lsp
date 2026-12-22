# Operator calibration matrix — итоговая сводка

Корень: `/tmp/opencode/operators-matrix-20261222-051715`

Движок: DayZServer 1.30.164484.93 (Linux), только временный мод `@PercentSweepTmp<i>`, `verifySignatures=0`, 4 воркера (порты 2033–2036, instanceId 77–80, `shardId` `pcts00..03`).

## Счётчики

| Всего | OK | COMPILE-ERR | RUNTIME-ERR | TIMEOUT |
|---|---|---|---|---|
| 2262 | 442 | 1820 | 0 | 0 |

| Блок | Кейсов | OK | COMPILE-ERR | RUNTIME-ERR | TIMEOUT |
|---|---|---|---|---|---|
| A | 125 | 12 | 113 | 0 | 0 |
| B | 1730 | 332 | 1398 | 0 | 0 |
| C | 120 | 34 | 86 | 0 | 0 |
| D | 250 | 55 | 195 | 0 | 0 |
| E | 37 | 9 | 28 | 0 | 0 |

**UNEXPECTED относительно expected-эвристики:** 0 (подробности `results/unexpected.tsv`).

Wall-time воркеров (4 параллельно): w0 08:21:25→08:29:16; w1 08:21:25→08:29:16; w2 08:21:25→08:29:22; w3 08:21:25→08:29:19.

### Главные находки (кратко)

- `%`: валидны только операнды `int/bool` (`bool`=0/1); `float`-операнд → `Unknown operator '%'`; любой валидный `%` в `float`-контексте → `Unknown operator '%'` (баг подтверждён). Контексты `int`/`bool` OK, `vector` → нулевой вектор, `string` → ERR.
- `%=` — `Syntax error` ВСЕГДА (даже `ia %= ib`); унарный `+x` — `Syntax error` для всех 5 типов.
- Bitwise compound на `float` LHS (`&= |= ^= <<= >>=`) и same-type на `vector`/`string` (`*= /= &= |= ^= <<= >>=`) → `Internal compiler error ... enf_scriptcompiler.cpp : 11363`; `int` LHS принимает float/bool RHS в bitwise compound (`ia &= fb`→2 и т.п.).
- `&&`/`||` компилируются для ЛЮБЫХ типов операндов в контексте `int/float/bool` (vector/string — truthy); контекст `vector`/`string` → `Can't condition to non numeric type`.
- Сравнения не-KNOWN-GOOD пар (`int == bool`, `bool < int`, `vector < vector` и т.п.) компилируются в контексте `int/float/bool`; `vector < vector` даёт 0/false, `vector > vector` — 1/true.
- `~float/~bool/~vector/~string` компилируются при ctx `int`/`bool`, возвращая мусорные int (битовая трактовка); при ctx `float/vector/string` — `'~' : illegal on operands of type '<ctx>'`.
- `++/--` для `string`/`vector` компилируются только в своём контексте с мусором (`++string` "abc"→"bc", `--string`→"", `++vector`→`Z`); prefix `++float/++bool/--float/--bool` OK.
- `v[0] = true` компилируется и даёт `1`; `v[i]` (i=3) → `0`; константный `v[3]` — compile error; любые `v[0] op= ...` и `v[0]++/--` — compile error (`not supported with array accessor []`, для `%=` — `Syntax error`).
- Context conversion: int/float результат в `vector` → `Z`; bool-результат в `vector/string` → `Can't condition to non numeric type`; `bool = float` — единственная дополнительная валидная простая конверсия (`2.5→true`).

Методика: 4 воркера, батчи по 30 кейсов на один запуск сервера. Компилятор Enforce сообщает ВСЕ ошибки файла с номерами строк (проверено на 25 независимых ошибках): ошибочные кейсы помечаются `COMPILE-ERR`, выжившие перезапускаются одним батчем; если ошибок нет — все кейсы батча выполняются за один `MissionServer.OnInit` и печатают `CASE <id>` + `result: <value>`. При runtime-сбое/таймауте — fallback делением пополам до одиночного кейса. Поэтому `time_s` в `results.tsv` — время серверного прогона, которым разрешён кейс (общее для батча; `batch_size`/`run_id` указаны рядом). Одиночный цикл по пилоту: compile-error ~5.3 с, OK ~15.3 с; батч: ~6.1 с на ошибках, ~16.8 с на валидном батче.

## Блок A — оператор `%` (полная сетка 5×5×5, без исключений)

Матрицы 5×5 (`lhs` строки × `rhs` столбцы) по каждому контексту-получателю; в ячейке `OK:<значение>` / `ERR` (`Z` = нулевой вектор).

### A: контекст `int`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | OK:1 | ERR | OK:0 | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | OK:1 | ERR | OK:0 | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### A: контекст `float`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | ERR | ERR | ERR | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | ERR | ERR | ERR | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### A: контекст `bool`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | OK:true | ERR | OK:false | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | OK:true | ERR | OK:false | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### A: контекст `vector`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | OK:Z | ERR | OK:Z | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | OK:Z | ERR | OK:Z | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### A: контекст `string`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | ERR | ERR | ERR | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | ERR | ERR | ERR | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### A: сводка по `%`

- Валидны только пары операндов `int % int`, `int % bool`, `bool % int`, `bool % bool` (`bool` ведёт себя как `int`: `true=1`, `false=0`).
- Любой `float`-операнд (`float % *`, `* % float`) → `Unknown operator '%'`.
- `float`-контекст получателя (`float res; res = <любой валидный %>;`) → `Unknown operator '%'` — это и есть баг из feedback (подтверждён для всех 4 валидных пар операндов).
- `vector`/`string`-операнды → ошибка (`Incompatible parameter 'v...'/'s...'` / `Unknown operator '%'` для отдельных сочетаний — см. `compile_errors.md`).
- Контексты получателя: `int` → OK (int), `bool` → OK (truthiness, напр. `1→true`), `vector` → OK с нулевым вектором `Z` (неявная конверсия int→vector), `string` → ERR (`Incompatible parameter '<rhs>'`).
- Значения `int%bool`/`bool%bool` при `bb=false` = 0 (деление на 0 в `%` молча даёт 0).

Валидные OK-кейсы блока A:

- `A0001` `ia % ib` ctx=`int` → `1`
- `A0003` `ia % ib` ctx=`bool` → `true`
- `A0004` `ia % ib` ctx=`vector` → `<0.000000, 0.000000, 0.000000>`
- `A0011` `ia % bb` ctx=`int` → `0`
- `A0013` `ia % bb` ctx=`bool` → `false`
- `A0014` `ia % bb` ctx=`vector` → `<0.000000, 0.000000, 0.000000>`
- `A0051` `ba % ib` ctx=`int` → `1`
- `A0053` `ba % ib` ctx=`bool` → `true`
- `A0054` `ba % ib` ctx=`vector` → `<0.000000, 0.000000, 0.000000>`
- `A0061` `ba % bb` ctx=`int` → `0`
- `A0063` `ba % bb` ctx=`bool` → `false`
- `A0064` `ba % bb` ctx=`vector` → `<0.000000, 0.000000, 0.000000>`

## Блок B — остальные 17 бинарных операторов (не-KNOWN-GOOD пары × 5 контекстов)

Матрица 5×5 (`lhs` строки × `rhs` столбцы) по каждому оператору. В ячейке — буквы контекстов, где результат OK: `I`=int, `F`=float, `B`=bool, `V`=vector, `S`=string; `ERR` = все 5 контекстов COMPILE-ERR; `-` = пара исключена как KNOWN-GOOD. Значения `print_value` по каждому OK-контексту — в разделе «OK-значения» ниже и в `results/ok_values.tsv`.

### B: `+`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | - | ERR | ERR |
| **float** | - | - | IFBV | ERR | ERR |
| **bool** | IFBV | IFBV | IFBV | ERR | ERR |
| **vector** | ERR | ERR | ERR | - | ERR |
| **string** | - | - | - | - | - |

### B: `-`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | IFBV | ERR | ERR |
| **float** | - | - | IFBV | ERR | ERR |
| **bool** | IFBV | IFBV | IFBV | ERR | ERR |
| **vector** | ERR | ERR | ERR | - | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### B: `*`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | IFBV | - | ERR |
| **float** | - | - | - | - | ERR |
| **bool** | IFBV | - | IFBV | ERR | ERR |
| **vector** | - | - | ERR | - | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### B: `/`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | IFBV | ERR | ERR |
| **float** | - | - | IFBV | ERR | ERR |
| **bool** | IFBV | IFBV | IFBV | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### B: `&`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | ERR | - | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | IBV | ERR | IBV | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### B: `|`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | ERR | IBV | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | IBV | ERR | - | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### B: `^`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | ERR | IBV | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | IBV | ERR | IBV | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### B: `<<`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | ERR | IBV | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | IBV | ERR | IBV | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### B: `>>`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | ERR | IBV | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | IBV | ERR | IBV | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### B: `==`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | IFB | ERR | ERR |
| **float** | - | - | IFB | ERR | ERR |
| **bool** | - | IFB | - | ERR | ERR |
| **vector** | ERR | ERR | ERR | IFB | ERR |
| **string** | ERR | ERR | ERR | ERR | - |

### B: `!=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | IFB | ERR | ERR |
| **float** | - | - | IFB | ERR | ERR |
| **bool** | IFB | IFB | - | ERR | ERR |
| **vector** | ERR | ERR | ERR | IFB | ERR |
| **string** | ERR | ERR | ERR | ERR | - |

### B: `<`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | IFB | ERR | ERR |
| **float** | - | - | IFB | ERR | ERR |
| **bool** | IFB | IFB | IFB | ERR | ERR |
| **vector** | ERR | ERR | ERR | IFB | ERR |
| **string** | ERR | ERR | ERR | ERR | - |

### B: `<=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | IFB | ERR | ERR |
| **float** | - | - | IFB | ERR | ERR |
| **bool** | IFB | IFB | IFB | ERR | ERR |
| **vector** | ERR | ERR | ERR | IFB | ERR |
| **string** | ERR | ERR | ERR | ERR | - |

### B: `>`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | IFB | ERR | ERR |
| **float** | - | - | IFB | ERR | ERR |
| **bool** | IFB | IFB | IFB | ERR | ERR |
| **vector** | ERR | ERR | ERR | IFB | ERR |
| **string** | ERR | ERR | ERR | ERR | - |

### B: `>=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | IFB | ERR | ERR |
| **float** | - | - | IFB | ERR | ERR |
| **bool** | IFB | IFB | IFB | ERR | ERR |
| **vector** | ERR | ERR | ERR | IFB | ERR |
| **string** | ERR | ERR | ERR | ERR | - |

### B: `&&`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IFB | IFB | - | IFB | IFB |
| **float** | IFB | IFB | - | IFB | IFB |
| **bool** | - | IFB | - | IFB | - |
| **vector** | IFB | IFB | IFB | IFB | IFB |
| **string** | IFB | IFB | - | IFB | IFB |

### B: `||`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IFB | IFB | - | IFB | IFB |
| **float** | IFB | IFB | IFB | IFB | IFB |
| **bool** | IFB | IFB | - | IFB | IFB |
| **vector** | IFB | IFB | IFB | IFB | IFB |
| **string** | IFB | IFB | IFB | IFB | IFB |

### B: сводка/семантика

- **Контекст-получатель `vector`/`string`** для булевых результатов (`comparisons`, `&&`, `||`) даёт `Can't condition to non numeric type`; для числовых результатов `vector` принимает и обнуляет (`Z`), `string` обычно `Incompatible parameter '<rhs>'`.
- **`&&` / `||`**: компилируются для ВСЕХ пар типов (int/float/bool/vector/string) при контексте `int/float/bool`; операнды конвертируются в truthiness (`vector` и непустая `string` истинны). Результат — bool (0/1, true/false). Это существенно шире KNOWN-GOOD из заметки.
- **Сравнения** (не-KNOWN-GOOD пары, напр. `int == bool`, `bool < int`, `vector < vector`): компилируются при контексте `int/float/bool`; результат bool. Для `vector < vector` и т.п. порядок даёт `bool` по непрозрачной семантике (см. значения: `va="1 2 3"`, `vb="4 5 6"`: `va < vb` → false, `va > vb` → true).
- **Арифметика bool**: `bool ± * / int|float|bool` компилируется (bool=0/1), значения числовые; `float / false` (деление на 0) даёт разный мусор в зависимости от контекста (`float`→0, `int`→10) — UB, не опираться.
- **Строковая арифметика** `string - * /` → `Unknown operator`; `string & | ^ << >>` — ошибки (`Incompatible parameter`/`Unknown operator`); `vector` bitwise — `Unknown operator '&'` и т.п.
- **`vector ± float/int`** не компилируется; `vector / vector` — ERR во всех контекстах; KNOWN-GOOD `vector + vector`, `vector - vector`, `vector * scalar/vector` не генерировались.
- `/` OK-примеры: `B0241` int / bool ctx=int→`0`; `B0242` int / bool ctx=float→`0`; `B0243` int / bool ctx=bool→`false`; `B0244` int / bool ctx=vector→`Z`; `B0256` float / bool ctx=int→`10`; `B0257` float / bool ctx=float→`0` …
- `&&` OK-примеры: `B1521` int && int ctx=int→`1`; `B1522` int && int ctx=float→`1`; `B1523` int && int ctx=bool→`true`; `B1526` int && float ctx=int→`1`; `B1527` int && float ctx=float→`1`; `B1528` int && float ctx=bool→`true` …
- `||` OK-примеры: `B1616` int || int ctx=int→`1`; `B1617` int || int ctx=float→`1`; `B1618` int || int ctx=bool→`true`; `B1621` int || float ctx=int→`1`; `B1622` int || float ctx=float→`1`; `B1623` int || float ctx=bool→`true` …
- `<` OK-примеры: `B1121` int < bool ctx=int→`0`; `B1122` int < bool ctx=float→`0`; `B1123` int < bool ctx=bool→`false`; `B1136` float < bool ctx=int→`0`; `B1137` float < bool ctx=float→`0`; `B1138` float < bool ctx=bool→`false` …
- `<=` OK-примеры: `B1221` int <= bool ctx=int→`0`; `B1222` int <= bool ctx=float→`0`; `B1223` int <= bool ctx=bool→`false`; `B1236` float <= bool ctx=int→`0`; `B1237` float <= bool ctx=float→`0`; `B1238` float <= bool ctx=bool→`false` …
- `>` OK-примеры: `B1321` int > bool ctx=int→`1`; `B1322` int > bool ctx=float→`1`; `B1323` int > bool ctx=bool→`true`; `B1336` float > bool ctx=int→`1`; `B1337` float > bool ctx=float→`1`; `B1338` float > bool ctx=bool→`true` …
- `>=` OK-примеры: `B1421` int >= bool ctx=int→`1`; `B1422` int >= bool ctx=float→`1`; `B1423` int >= bool ctx=bool→`true`; `B1436` float >= bool ctx=int→`1`; `B1437` float >= bool ctx=float→`1`; `B1438` float >= bool ctx=bool→`true` …
- `==` OK-примеры: `B0936` int == bool ctx=int→`0`; `B0937` int == bool ctx=float→`0`; `B0938` int == bool ctx=bool→`false`; `B0951` float == bool ctx=int→`0`; `B0952` float == bool ctx=float→`0`; `B0953` float == bool ctx=bool→`false` …
- `!=` OK-примеры: `B1026` int != bool ctx=int→`1`; `B1027` int != bool ctx=float→`1`; `B1028` int != bool ctx=bool→`true`; `B1041` float != bool ctx=int→`1`; `B1042` float != bool ctx=float→`1`; `B1043` float != bool ctx=bool→`true` …

## Блок C — унарные `- + ! ~` и `++/--` (prefix/postfix), кроме KNOWN-GOOD

Матрицы `type` × `context`; `OK:<значение>` / `ERR`. Для `++/--` печатается изменённая переменная-операнд (по ТЗ).

### C: `-`

| type\ctx | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | - | - | - |
| **float** | - | - | - | - | - |
| **bool** | OK:-1 | OK:-1 | OK:true | ERR | ERR |
| **vector** | - | - | - | - | - |
| **string** | ERR | ERR | ERR | ERR | ERR |

### C: `+`

| type\ctx | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | ERR | ERR | ERR | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | ERR | ERR | ERR | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### C: `!` — (все комбинации KNOWN-GOOD, не генерировались)

### C: `~`

| type\ctx | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | - | - | - |
| **float** | OK:-1089470465 | ERR | OK:true | ERR | ERR |
| **bool** | OK:-2 | ERR | OK:true | ERR | ERR |
| **vector** | OK:-786210761 | ERR | OK:true | ERR | ERR |
| **string** | OK:-1820102185 | ERR | OK:true | ERR | ERR |

### C: `++prefix`

| type\ctx | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | - | - | - |
| **float** | OK:8.5 | OK:8.5 | OK:8.5 | ERR | ERR |
| **bool** | OK:true | OK:true | OK:true | ERR | ERR |
| **vector** | ERR | ERR | ERR | OK:Z | ERR |
| **string** | ERR | ERR | ERR | ERR | OK:bc |

### C: `--prefix`

| type\ctx | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | - | - | - |
| **float** | OK:6.5 | OK:6.5 | OK:6.5 | ERR | ERR |
| **bool** | OK:false | OK:false | OK:false | ERR | ERR |
| **vector** | ERR | ERR | ERR | OK:<-0.000000, 0.000000, 2.000015> | ERR |
| **string** | ERR | ERR | ERR | ERR | OK: |

### C: `++postfix`

| type\ctx | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | - | - | - |
| **float** | - | - | - | - | - |
| **bool** | - | - | - | - | - |
| **vector** | ERR | ERR | ERR | OK:Z | ERR |
| **string** | ERR | ERR | ERR | ERR | OK:bc |

### C: `--postfix`

| type\ctx | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | - | - | - |
| **float** | - | - | - | - | - |
| **bool** | OK:false | OK:false | OK:false | ERR | ERR |
| **vector** | ERR | ERR | ERR | OK:<-0.000000, 0.000000, 2.000015> | ERR |
| **string** | ERR | ERR | ERR | ERR | OK: |

### C: сводка

- Унарный `+` (`+x`) — **Syntax error** для ВСЕХ 5 типов и контекстов.
- Унарный `-`: `-bool` компилируется (bool как int: `-true=-1`, `-false=0`); `-string` → `Bad type 'sa'`; `-int/-float/-vector` KNOWN-GOOD (не генерировались).
- `~`: KNOWN-GOOD только `~int`; для `float/bool/vector/string` при ctx `int`/`bool` компилируется и возвращает мусорные int-значения (битовая интерпретация: `~7.5`→`-1089470465`, `~vector`/`~string`→ недетерминированный мусор (напр. `-786210761`/`-1820102185`; меняется между запусками — UB, подтверждено одиночными повторами), `~bool`→`-2`/`true`); при ctx `float`/`vector`/`string` — `'~' : illegal on operands of type '<ctx_type>'` (сообщение называет тип контекста!). Семантика для не-int — UB.
- `++/--` prefix на `float`/`bool` компилируются (инкремент/декремент как числа: `7.5→8.5/6.5`, `true++→true`, `true--→false`) при ctx `int/float/bool`; на `string`/`vector` — компилируются ТОЛЬКО при ctx того же типа с мусорной семантикой (`++string` "abc"→"bc", `--string`→"", `++vector`→`Z`, `--vector`→`<-0.000000, 0.000000, 2.000015>`); в остальных контекстах `Incompatible parameter 'res'`.
- Постфиксные `string++/--` и `vector++/--` в своём контексте тоже компилируются (те же странные значения: `string++`→`bc`, `string--`→пусто, `vector++`→`Z`, `vector--`→`<-0.000000, 0.000000, 2.000015>`); при других контекстах — `Can't find variable 'va'/'sa'` (особенность компилятора). `bool--` постфиксный (ctx int/float/bool) → false; `--prefix bool` → false; ctx vector/string → Can't find variable.
- `!` полностью исключён как KNOWN-GOOD (все 5 типов; в матрице нет).


## Блок D — присваивания `op=` и простое `=`

Матрицы 5×5 (`lhs` строки × `rhs` столбцы); результат — значение LHS после операции; `OK:<значение>` / `ERR`; `-` = пара KNOWN-GOOD (не генерировалась).

### D: `+=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | OK:10 | - | OK:7 | ERR | ERR |
| **float** | - | OK:10 | OK:7.5 | ERR | ERR |
| **bool** | OK:true | OK:true | OK:true | ERR | ERR |
| **vector** | ERR | ERR | ERR | - | ERR |
| **string** | ERR | ERR | ERR | ERR | - |

### D: `-=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | OK:4 | - | OK:7 | ERR | ERR |
| **float** | - | OK:5 | OK:7.5 | ERR | ERR |
| **bool** | OK:true | OK:true | OK:true | ERR | ERR |
| **vector** | ERR | ERR | ERR | - | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### D: `*=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | OK:21 | OK:14 | OK:0 | ERR | ERR |
| **float** | - | OK:18.75 | OK:0 | ERR | ERR |
| **bool** | OK:true | OK:true | OK:false | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### D: `/=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | OK:2 | OK:3 | OK:7 | ERR | ERR |
| **float** | - | OK:3 | OK:7.5 | ERR | ERR |
| **bool** | OK:false | OK:false | OK:true | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### D: `%=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | ERR | ERR | ERR | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | ERR | ERR | ERR | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### D: `&=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | OK:2 | OK:0 | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | OK:true | OK:false | - | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### D: `|=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | OK:7 | OK:7 | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | OK:true | OK:true | - | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### D: `^=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | OK:5 | OK:7 | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | OK:true | OK:true | OK:true | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### D: `<<=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | OK:56 | OK:28 | OK:7 | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | OK:true | OK:true | OK:true | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### D: `>>=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | OK:1 | OK:7 | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | OK:false | OK:false | OK:true | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

### D: `=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | - | ERR | ERR |
| **float** | - | - | - | ERR | ERR |
| **bool** | - | OK:true | - | ERR | ERR |
| **vector** | ERR | ERR | ERR | - | ERR |
| **string** | ERR | ERR | ERR | ERR | - |

### D: сводка

- **`%=` — `Syntax error` для ВСЕХ 5×5 комбинаций** (включая `ia %= ib`). Оператор `%=` в Enforce 1.30 не поддерживается парсером.
- **`float` LHS с `&= |= ^= <<= >>=` (int/float/bool RHS) → `Internal compiler error /.../enf_scriptcompiler.cpp : 11363`** (компилятор падает внутренней ошибкой).
- **`vector`/`string` LHS**: same-type RHS для `*= /= &= |= ^= <<= >>=` → `Internal compiler error : 11363`; исключения (KNOWN-GOOD, не генерировались): `vector += vector`, `vector -= vector`, `string += string`; `%=` — Syntax error. Все остальные RHS → `Incompatible parameter '@v00'/'@s00'`.
- **`int`/`bool` LHS**: `+= -= *= /=` работают с `int/float/bool` RHS (числовые и bool-конверсии), в т.ч. не-KNOWN-GOOD смеси (`int *= float`, `int /= float`, `bool += int/float/bool` и т.д. — см. матрицы/значения); с `vector/string` RHS — ERR.
- **`int` LHS с float/bool RHS в bitwise compound**: `int &= float`, `|= float`, `^= float`, `<<= float/int/bool`, `>>= float/bool` компилируются (float усекается/конвертируется; пример `ia=7, fb=2.5`: `ia &= fb`→2, `ia |= fb`→7, `ia ^= fb`→5, `ia <<= ib`→56, `ia >>= fb`→1); `vector`/`string` RHS — ERR.
- **`vector`/`string` LHS** в валидных (не-ICE, не-`%=`) случаях работают только `vector +=/-= vector` и `string += string` (KNOWN-GOOD, исключены); все прочие RHS → `Incompatible parameter '@v00'/'@s00'`.
- **Простое `=`**: после исключения same-type и KNOWN-GOOD (`float=int`, `int=float`, `float=bool`, `int=bool`, `bool=int`) остались 15 пар; единственная дополнительная валидная — **`bool = float`** → `true` (2.5→true). Остальные (int/float/vector/string LHS с несовместимым RHS) → `Incompatible parameter '<lhs_var>'`.
- Для `vector`/`string` LHS с несовместимым RHS сообщение называет переменную LHS (`'@v00'/'@s00'` для compound; `'va'/'sa'` для simple `=`); для `int/float` compound — `'@m00'/'@f00'`; для `string` RHS в int/float compound — `'@m00'/'@f00'`.


## Блок E — `vector[i]` (компоненты вектора)

| id | lhs | rhs | expr | result | value/error |
|---|---|---|---|---|---|
| E0001 | vector | int | `v[0] += 1` | COMPILE-ERR | `Operator '+=' not supported with array accessor [] (TODO)` |
| E0002 | vector | float | `v[0] += 1.5` | COMPILE-ERR | `Operator '+=' not supported with array accessor [] (TODO)` |
| E0003 | vector | int | `v[0] -= 1` | COMPILE-ERR | `Operator '-=' not supported with array accessor [] (TODO)` |
| E0004 | vector | float | `v[0] -= 1.5` | COMPILE-ERR | `Operator '-=' not supported with array accessor [] (TODO)` |
| E0005 | vector | int | `v[0] *= 1` | COMPILE-ERR | `Operator '*=' not supported with array accessor [] (TODO)` |
| E0006 | vector | float | `v[0] *= 1.5` | COMPILE-ERR | `Operator '*=' not supported with array accessor [] (TODO)` |
| E0007 | vector | int | `v[0] /= 1` | COMPILE-ERR | `Operator '/=' not supported with array accessor [] (TODO)` |
| E0008 | vector | float | `v[0] /= 1.5` | COMPILE-ERR | `Operator '/=' not supported with array accessor [] (TODO)` |
| E0009 | vector | int | `v[0] %= 1` | COMPILE-ERR | `Syntax error` |
| E0010 | vector | float | `v[0] %= 1.5` | COMPILE-ERR | `Syntax error` |
| E0011 | vector | int | `v[0] &= 1` | COMPILE-ERR | `Operator '&=' not supported with array accessor [] (TODO)` |
| E0012 | vector | float | `v[0] &= 1.5` | COMPILE-ERR | `Operator '&=' not supported with array accessor [] (TODO)` |
| E0013 | vector | int | `v[0] \|= 1` | COMPILE-ERR | `Operator '\|=' not supported with array accessor [] (TODO)` |
| E0014 | vector | float | `v[0] \|= 1.5` | COMPILE-ERR | `Operator '\|=' not supported with array accessor [] (TODO)` |
| E0015 | vector | int | `v[0] ^= 1` | COMPILE-ERR | `Operator '^=' not supported with array accessor [] (TODO)` |
| E0016 | vector | float | `v[0] ^= 1.5` | COMPILE-ERR | `Operator '^=' not supported with array accessor [] (TODO)` |
| E0017 | vector | int | `v[0] <<= 1` | COMPILE-ERR | `Operator '<<=' not supported with array accessor [] (TODO)` |
| E0018 | vector | float | `v[0] <<= 1.5` | COMPILE-ERR | `Operator '<<=' not supported with array accessor [] (TODO)` |
| E0019 | vector | int | `v[0] >>= 1` | COMPILE-ERR | `Operator '>>=' not supported with array accessor [] (TODO)` |
| E0020 | vector | float | `v[0] >>= 1.5` | COMPILE-ERR | `Operator '>>=' not supported with array accessor [] (TODO)` |
| E0021 | vector |  | `v[0]++` | COMPILE-ERR | `Operator '++' is not supported on temporary values (TODO)` |
| E0022 | vector |  | `v[0]--` | COMPILE-ERR | `Operator '--' is not supported on temporary values (TODO)` |
| E0023 | vector | int | `v[0] = 5` | OK | `5` |
| E0024 | vector | float | `v[0] = 5.5` | OK | `5.5` |
| E0025 | vector | bool | `v[0] = true` | OK | `1` |
| E0026 | vector | string | `v[0] = "1 2 3"` | COMPILE-ERR | `Incompatible parameter 'v'` |
| E0027 | vector | int | `v[1] += 1` | COMPILE-ERR | `Operator '+=' not supported with array accessor [] (TODO)` |
| E0028 | vector | int | `v[2] *= 2` | COMPILE-ERR | `Operator '*=' not supported with array accessor [] (TODO)` |
| E0029 | vector | int | `v[1] = 5` | OK | `5` |
| E0030 | vector |  | `v[2]++` | COMPILE-ERR | `Index out of range (1 >= 2) 'v'` |
| E0031 | vector |  | `v[3]` | COMPILE-ERR | `Subscript out of range on variable v` |
| E0032 | vector | int | `v[i] (i=3)` | OK | `0` |
| E0033 | vector |  | `x = v[0]; x += 1; v[0] = x;` | OK | `2` |
| E0034 | float | float | `v[0] + v[1]` | OK | `3` |
| E0035 | float | float | `v[0] < v[1]` | OK | `true` |
| E0036 | float | float | `v[0] == v[1]` | OK | `false` |
| E0037 | float | float | `v[0] % v[1]` | COMPILE-ERR | `Unknown operator '%'` |

### E: сводка

- **Любое составное присваивание компоненте** `v[0] += -= *= /= &= |= ^= <<= >>= 1/1.5` — COMPILE-ERR `Operator '<op>' not supported with array accessor [] (TODO)` (для `%=` — `Syntax error`).
- `v[0]++`, `v[0]--` — COMPILE-ERR `Operator '++'/'--' is not supported on temporary values (TODO)`. `v[2]++` дал `Index out of range (1 >= 2) 'v'` (та же категория ошибки; отдельная странность компилятора).
- **`v[0] = int/float`** — OK (`5`→`5`, `5.5`→`5.5`); **`v[0] = true`** — OK и печатает `1` (bool→float); **`v[0] = "1 2 3"`** — COMPILE-ERR `Incompatible parameter 'v'`.
- **`v[1] = 5`** — OK (`5`); `v[1] += 1` / `v[2] *= 2` — ERR (как все compound на компонентах).
- **`v[3]` константой** — COMPILE-ERR `Subscript out of range on variable v`.
- **`v[i]` с `int i = 3`** — OK, молча возвращает `0`.
- **контроль** `x = v[0]; x += 1; v[0] = x;` — OK, `v[0]` = `2`.
- **чтение**: `v[0] + v[1]`→`3` (float); `v[0] < v[1]`→`true`; `v[0] == v[1]`→`false`; `v[0] % v[1]` — COMPILE-ERR `Unknown operator '%'` (float-операнды/контекст).


## UNEXPECTED относительно expected-эвристики

Нет расхождений (все definite-ожидания `ok`/`error` подтвердились; большинство кейсов имели expected=unknown).


## Ошибки компиляции — сгруппировано по точному тексту `SCRIPT (E)`

Полный список с `error_line`/`error_raw` для каждого кейса — `results/compile_errors.tsv` (и читаемый `results/compile_errors.md`). Ниже — все уникальные тексты и примеры выражений.

Уникальных текстов ошибок: **48**; всего COMPILE-ERR: **1820**.

| count | error_text | примеры (id: expr, ctx) |
|---|---|---|
| 318 | `Can't condition to non numeric type` | `B0939`: `ia == bb` (vector); `B0940`: `ia == bb` (string); `B0944`: `ia == vb` (vector); `B0945`: `ia == vb` (string); `B0949`: `ia == sb` (vector) … (+313) |
| 207 | `Incompatible parameter 'sb'` | `A0021`: `ia % sb` (int); `A0022`: `ia % sb` (float); `A0023`: `ia % sb` (bool); `A0025`: `ia % sb` (string); `A0046`: `fa % sb` (int) … (+202) |
| 124 | `Incompatible parameter 'vb'` | `A0017`: `ia % vb` (float); `A0020`: `ia % vb` (string); `A0041`: `fa % vb` (int); `A0042`: `fa % vb` (float); `A0043`: `fa % vb` (bool) … (+119) |
| 103 | `Incompatible parameter 'bb'` | `A0015`: `ia % bb` (string); `A0040`: `fa % bb` (string); `A0065`: `ba % bb` (string); `A0086`: `va % bb` (int); `A0087`: `va % bb` (float) … (+98) |
| 93 | `Incompatible parameter 'fb'` | `A0010`: `ia % fb` (string); `A0035`: `fa % fb` (string); `A0060`: `ba % fb` (string); `A0081`: `va % fb` (int); `A0082`: `va % fb` (float) … (+88) |
| 89 | `Incompatible parameter 'ib'` | `A0005`: `ia % ib` (string); `A0030`: `fa % ib` (string); `A0055`: `ba % ib` (string); `A0076`: `va % ib` (int); `A0077`: `va % ib` (float) … (+84) |
| 78 | `Incompatible parameter 'ba'` | `A0066`: `ba % vb` (int); `A0068`: `ba % vb` (bool); `A0069`: `ba % vb` (vector); `A0074`: `ba % sb` (vector); `B0041`: `ba + vb` (int) … (+73) |
| 76 | `Incompatible parameter 'va'` | `B0981`: `va == ib` (int); `B0982`: `va == ib` (float); `B0983`: `va == ib` (bool); `B0986`: `va == fb` (int); `B0987`: `va == fb` (float) … (+71) |
| 76 | `Incompatible parameter 'sa'` | `B1006`: `sa == ib` (int); `B1007`: `sa == ib` (float); `B1008`: `sa == ib` (bool); `B1011`: `sa == fb` (int); `B1012`: `sa == fb` (float) … (+71) |
| 75 | `Incompatible parameter 'ia'` | `A0016`: `ia % vb` (int); `A0018`: `ia % vb` (bool); `A0019`: `ia % vb` (vector); `A0024`: `ia % sb` (vector); `B0001`: `ia + vb` (int) … (+70) |
| 52 | `Syntax error` | `C0011`: `+ia` (int); `C0012`: `+ia` (float); `C0013`: `+ia` (bool); `C0014`: `+ia` (vector); `C0015`: `+ia` (string) … (+47) |
| 38 | `Unknown operator '%'` | `A0002`: `ia % ib` (float); `A0006`: `ia % fb` (int); `A0007`: `ia % fb` (float); `A0008`: `ia % fb` (bool); `A0009`: `ia % fb` (vector) … (+33) |
| 38 | `Incompatible parameter 'fa'` | `B0956`: `fa == vb` (int); `B0957`: `fa == vb` (float); `B0958`: `fa == vb` (bool); `B0961`: `fa == sb` (int); `B0962`: `fa == sb` (float) … (+33) |
| 36 | `Unknown operator '^'` | `B0576`: `ia ^ fb` (int); `B0577`: `ia ^ fb` (float); `B0578`: `ia ^ fb` (bool); `B0579`: `ia ^ fb` (vector); `B0582`: `ia ^ bb` (float) … (+31) |
| 36 | `Unknown operator '<<'` | `B0696`: `ia << fb` (int); `B0697`: `ia << fb` (float); `B0698`: `ia << fb` (bool); `B0699`: `ia << fb` (vector); `B0702`: `ia << bb` (float) … (+31) |
| 36 | `Unknown operator '>>'` | `B0816`: `ia >> fb` (int); `B0817`: `ia >> fb` (float); `B0818`: `ia >> fb` (bool); `B0819`: `ia >> fb` (vector); `B0822`: `ia >> bb` (float) … (+31) |
| 36 | `Incompatible parameter '@m00'` | `D0003`: `ia += vb` (int); `D0004`: `ia += sb` (int); `D0012`: `ba += vb` (bool); `D0013`: `ba += sb` (bool); `D0024`: `ia -= vb` (int) … (+31) |
| 36 | `Incompatible parameter '@v00'` | `D0014`: `va += ib` (vector); `D0015`: `va += fb` (vector); `D0016`: `va += bb` (vector); `D0017`: `va += sb` (vector); `D0035`: `va -= ib` (vector) … (+31) |
| 36 | `Incompatible parameter '@s00'` | `D0018`: `sa += ib` (string); `D0019`: `sa += fb` (string); `D0020`: `sa += bb` (string); `D0021`: `sa += vb` (string); `D0039`: `sa -= ib` (string) … (+31) |
| 35 | `Unknown operator '&'` | `B0346`: `ia & fb` (int); `B0347`: `ia & fb` (float); `B0348`: `ia & fb` (bool); `B0349`: `ia & fb` (vector); `B0361`: `fa & ib` (int) … (+30) |
| 35 | `Unknown operator '\|'` | `B0461`: `ia \| fb` (int); `B0462`: `ia \| fb` (float); `B0463`: `ia \| fb` (bool); `B0464`: `ia \| fb` (vector); `B0467`: `ia \| bb` (float) … (+30) |
| 30 | `Internal compiler error /data/jenkins-agent/workspace/_Continuous_branches_stable_0130/CodeSVN/Enfusion/src/script/enf_scriptcompiler.cpp : 11363` | `D0043`: `sa -= sb` (string); `D0061`: `va *= vb` (vector); `D0067`: `sa *= sb` (string); `D0085`: `va /= vb` (vector); `D0091`: `sa /= sb` (string) … (+25) |
| 26 | `Incompatible parameter 'res'` | `C0004`: `-ba` (vector); `C0005`: `-ba` (string); `C0059`: `++fa` (vector); `C0060`: `++fa` (string); `C0064`: `++ba` (vector) … (+21) |
| 18 | `Incompatible parameter '@f00'` | `D0007`: `fa += vb` (float); `D0008`: `fa += sb` (float); `D0028`: `fa -= vb` (float); `D0029`: `fa -= sb` (float); `D0051`: `fa *= vb` (float) … (+13) |
| 13 | `Unknown operator '/'` | `B0311`: `va / vb` (int); `B0313`: `va / vb` (bool); `B0314`: `va / vb` (vector); `B0324`: `sa / ib` (vector); `B0325`: `sa / ib` (string) … (+8) |
| 10 | `Unknown operator '-'` | `B0149`: `sa - ib` (vector); `B0150`: `sa - ib` (string); `B0154`: `sa - fb` (vector); `B0155`: `sa - fb` (string); `B0159`: `sa - bb` (vector) … (+5) |
| 10 | `Unknown operator '*'` | `B0219`: `sa * ib` (vector); `B0220`: `sa * ib` (string); `B0224`: `sa * fb` (vector); `B0225`: `sa * fb` (string); `B0229`: `sa * bb` (vector) … (+5) |
| 8 | `Can't find variable 'va'` | `C0096`: `va++` (int); `C0097`: `va++` (float); `C0098`: `va++` (bool); `C0100`: `va++` (string); `C0111`: `va--` (int) … (+3) |
| 8 | `Can't find variable 'sa'` | `C0101`: `sa++` (int); `C0102`: `sa++` (float); `C0103`: `sa++` (bool); `C0104`: `sa++` (vector); `C0116`: `sa--` (int) … (+3) |
| 5 | `Bad type 'sa'` | `C0006`: `-sa` (int); `C0007`: `-sa` (float); `C0008`: `-sa` (bool); `C0009`: `-sa` (vector); `C0010`: `-sa` (string) |
| 4 | `'~' : illegal on operands of type 'float'` | `C0037`: `~fa` (float); `C0042`: `~ba` (float); `C0047`: `~va` (float); `C0052`: `~sa` (float) |
| 4 | `'~' : illegal on operands of type 'vector'` | `C0039`: `~fa` (vector); `C0044`: `~ba` (vector); `C0049`: `~va` (vector); `C0054`: `~sa` (vector) |
| 4 | `'~' : illegal on operands of type 'string'` | `C0040`: `~fa` (string); `C0045`: `~ba` (string); `C0050`: `~va` (string); `C0055`: `~sa` (string) |
| 3 | `Operator '+=' not supported with array accessor [] (TODO)` | `E0001`: `v[0] += 1` (float); `E0002`: `v[0] += 1.5` (float); `E0027`: `v[1] += 1` (float) |
| 3 | `Operator '*=' not supported with array accessor [] (TODO)` | `E0005`: `v[0] *= 1` (float); `E0006`: `v[0] *= 1.5` (float); `E0028`: `v[2] *= 2` (float) |
| 2 | `Can't find variable 'ba'` | `C0109`: `ba--` (vector); `C0110`: `ba--` (string) |
| 2 | `Operator '-=' not supported with array accessor [] (TODO)` | `E0003`: `v[0] -= 1` (float); `E0004`: `v[0] -= 1.5` (float) |
| 2 | `Operator '/=' not supported with array accessor [] (TODO)` | `E0007`: `v[0] /= 1` (float); `E0008`: `v[0] /= 1.5` (float) |
| 2 | `Operator '&=' not supported with array accessor [] (TODO)` | `E0011`: `v[0] &= 1` (float); `E0012`: `v[0] &= 1.5` (float) |
| 2 | `Operator '\|=' not supported with array accessor [] (TODO)` | `E0013`: `v[0] \|= 1` (float); `E0014`: `v[0] \|= 1.5` (float) |
| 2 | `Operator '^=' not supported with array accessor [] (TODO)` | `E0015`: `v[0] ^= 1` (float); `E0016`: `v[0] ^= 1.5` (float) |
| 2 | `Operator '<<=' not supported with array accessor [] (TODO)` | `E0017`: `v[0] <<= 1` (float); `E0018`: `v[0] <<= 1.5` (float) |
| 2 | `Operator '>>=' not supported with array accessor [] (TODO)` | `E0019`: `v[0] >>= 1` (float); `E0020`: `v[0] >>= 1.5` (float) |
| 1 | `Operator '++' is not supported on temporary values (TODO)` | `E0021`: `v[0]++` (float) |
| 1 | `Operator '--' is not supported on temporary values (TODO)` | `E0022`: `v[0]--` (float) |
| 1 | `Incompatible parameter 'v'` | `E0026`: `v[0] = "1 2 3"` (float) |
| 1 | `Index out of range (1 >= 2) 'v'` | `E0030`: `v[2]++` (float) |
| 1 | `Subscript out of range on variable v` | `E0031`: `v[3]` (float) |


## Фактические `Print`-выводы для всех валидных комбинаций (OK)

Все 442 OK-кейса; `print_value` — строка после `result: `. Для `op=`/`++` печаталась изменённая переменная/компонент (по ТЗ). Полная таблица также в `results/ok_values.tsv`.

### OK блок A

| id | op | lhs | rhs | ctx | expr | print_value |
|---|---|---|---|---|---|---|
| A0001 | `%` | int | int | int | `ia % ib` | `1` |
| A0003 | `%` | int | int | bool | `ia % ib` | `true` |
| A0004 | `%` | int | int | vector | `ia % ib` | `<0.000000, 0.000000, 0.000000>` |
| A0011 | `%` | int | bool | int | `ia % bb` | `0` |
| A0013 | `%` | int | bool | bool | `ia % bb` | `false` |
| A0014 | `%` | int | bool | vector | `ia % bb` | `<0.000000, 0.000000, 0.000000>` |
| A0051 | `%` | bool | int | int | `ba % ib` | `1` |
| A0053 | `%` | bool | int | bool | `ba % ib` | `true` |
| A0054 | `%` | bool | int | vector | `ba % ib` | `<0.000000, 0.000000, 0.000000>` |
| A0061 | `%` | bool | bool | int | `ba % bb` | `0` |
| A0063 | `%` | bool | bool | bool | `ba % bb` | `false` |
| A0064 | `%` | bool | bool | vector | `ba % bb` | `<0.000000, 0.000000, 0.000000>` |

### OK блок B

| id | op | lhs | rhs | ctx | expr | print_value |
|---|---|---|---|---|---|---|
| B0011 | `+` | float | bool | int | `fa + bb` | `7` |
| B0012 | `+` | float | bool | float | `fa + bb` | `7.5` |
| B0013 | `+` | float | bool | bool | `fa + bb` | `true` |
| B0014 | `+` | float | bool | vector | `fa + bb` | `<0.000000, 0.000000, 0.000000>` |
| B0026 | `+` | bool | int | int | `ba + ib` | `4` |
| B0027 | `+` | bool | int | float | `ba + ib` | `4` |
| B0028 | `+` | bool | int | bool | `ba + ib` | `true` |
| B0029 | `+` | bool | int | vector | `ba + ib` | `<0.000000, 0.000000, 0.000000>` |
| B0031 | `+` | bool | float | int | `ba + fb` | `3` |
| B0032 | `+` | bool | float | float | `ba + fb` | `3.5` |
| B0033 | `+` | bool | float | bool | `ba + fb` | `true` |
| B0034 | `+` | bool | float | vector | `ba + fb` | `<0.000000, 0.000000, 0.000000>` |
| B0036 | `+` | bool | bool | int | `ba + bb` | `1` |
| B0037 | `+` | bool | bool | float | `ba + bb` | `1` |
| B0038 | `+` | bool | bool | bool | `ba + bb` | `true` |
| B0039 | `+` | bool | bool | vector | `ba + bb` | `<0.000000, 0.000000, 0.000000>` |
| B0071 | `-` | int | bool | int | `ia - bb` | `7` |
| B0072 | `-` | int | bool | float | `ia - bb` | `7` |
| B0073 | `-` | int | bool | bool | `ia - bb` | `true` |
| B0074 | `-` | int | bool | vector | `ia - bb` | `<0.000000, 0.000000, 0.000000>` |
| B0086 | `-` | float | bool | int | `fa - bb` | `7` |
| B0087 | `-` | float | bool | float | `fa - bb` | `7.5` |
| B0088 | `-` | float | bool | bool | `fa - bb` | `true` |
| B0089 | `-` | float | bool | vector | `fa - bb` | `<0.000000, 0.000000, 0.000000>` |
| B0101 | `-` | bool | int | int | `ba - ib` | `-2` |
| B0102 | `-` | bool | int | float | `ba - ib` | `-2` |
| B0103 | `-` | bool | int | bool | `ba - ib` | `true` |
| B0104 | `-` | bool | int | vector | `ba - ib` | `<0.000000, 0.000000, 0.000000>` |
| B0106 | `-` | bool | float | int | `ba - fb` | `-1` |
| B0107 | `-` | bool | float | float | `ba - fb` | `-1.5` |
| B0108 | `-` | bool | float | bool | `ba - fb` | `true` |
| B0109 | `-` | bool | float | vector | `ba - fb` | `<0.000000, 0.000000, 0.000000>` |
| B0111 | `-` | bool | bool | int | `ba - bb` | `1` |
| B0112 | `-` | bool | bool | float | `ba - bb` | `1` |
| B0113 | `-` | bool | bool | bool | `ba - bb` | `true` |
| B0114 | `-` | bool | bool | vector | `ba - bb` | `<0.000000, 0.000000, 0.000000>` |
| B0171 | `*` | int | bool | int | `ia * bb` | `0` |
| B0172 | `*` | int | bool | float | `ia * bb` | `0` |
| B0173 | `*` | int | bool | bool | `ia * bb` | `false` |
| B0174 | `*` | int | bool | vector | `ia * bb` | `<0.000000, 0.000000, 0.000000>` |
| B0186 | `*` | bool | int | int | `ba * ib` | `3` |
| B0187 | `*` | bool | int | float | `ba * ib` | `3` |
| B0188 | `*` | bool | int | bool | `ba * ib` | `true` |
| B0189 | `*` | bool | int | vector | `ba * ib` | `<0.000000, 0.000000, 0.000000>` |
| B0191 | `*` | bool | bool | int | `ba * bb` | `0` |
| B0192 | `*` | bool | bool | float | `ba * bb` | `0` |
| B0193 | `*` | bool | bool | bool | `ba * bb` | `false` |
| B0194 | `*` | bool | bool | vector | `ba * bb` | `<0.000000, 0.000000, 0.000000>` |
| B0241 | `/` | int | bool | int | `ia / bb` | `0` |
| B0242 | `/` | int | bool | float | `ia / bb` | `0` |
| B0243 | `/` | int | bool | bool | `ia / bb` | `false` |
| B0244 | `/` | int | bool | vector | `ia / bb` | `<0.000000, 0.000000, 0.000000>` |
| B0256 | `/` | float | bool | int | `fa / bb` | `10` |
| B0257 | `/` | float | bool | float | `fa / bb` | `0` |
| B0258 | `/` | float | bool | bool | `fa / bb` | `true` |
| B0259 | `/` | float | bool | vector | `fa / bb` | `<0.000000, 0.000000, 0.000000>` |
| B0271 | `/` | bool | int | int | `ba / ib` | `0` |
| B0272 | `/` | bool | int | float | `ba / ib` | `0.333333` |
| B0273 | `/` | bool | int | bool | `ba / ib` | `false` |
| B0274 | `/` | bool | int | vector | `ba / ib` | `<0.000000, 0.000000, 0.000000>` |
| B0276 | `/` | bool | float | int | `ba / fb` | `0` |
| B0277 | `/` | bool | float | float | `ba / fb` | `0.4` |
| B0278 | `/` | bool | float | bool | `ba / fb` | `false` |
| B0279 | `/` | bool | float | vector | `ba / fb` | `<0.000000, 0.000000, 0.000000>` |
| B0281 | `/` | bool | bool | int | `ba / bb` | `0` |
| B0282 | `/` | bool | bool | float | `ba / bb` | `0` |
| B0283 | `/` | bool | bool | bool | `ba / bb` | `false` |
| B0284 | `/` | bool | bool | vector | `ba / bb` | `<0.000000, 0.000000, 0.000000>` |
| B0386 | `&` | bool | int | int | `ba & ib` | `1` |
| B0388 | `&` | bool | int | bool | `ba & ib` | `true` |
| B0389 | `&` | bool | int | vector | `ba & ib` | `<0.000000, 0.000000, 0.000000>` |
| B0396 | `&` | bool | bool | int | `ba & bb` | `0` |
| B0398 | `&` | bool | bool | bool | `ba & bb` | `false` |
| B0399 | `&` | bool | bool | vector | `ba & bb` | `<0.000000, 0.000000, 0.000000>` |
| B0466 | `\|` | int | bool | int | `ia \| bb` | `7` |
| B0468 | `\|` | int | bool | bool | `ia \| bb` | `true` |
| B0469 | `\|` | int | bool | vector | `ia \| bb` | `<0.000000, 0.000000, 0.000000>` |
| B0506 | `\|` | bool | int | int | `ba \| ib` | `3` |
| B0508 | `\|` | bool | int | bool | `ba \| ib` | `true` |
| B0509 | `\|` | bool | int | vector | `ba \| ib` | `<0.000000, 0.000000, 0.000000>` |
| B0581 | `^` | int | bool | int | `ia ^ bb` | `7` |
| B0583 | `^` | int | bool | bool | `ia ^ bb` | `true` |
| B0584 | `^` | int | bool | vector | `ia ^ bb` | `<0.000000, 0.000000, 0.000000>` |
| B0621 | `^` | bool | int | int | `ba ^ ib` | `2` |
| B0623 | `^` | bool | int | bool | `ba ^ ib` | `true` |
| B0624 | `^` | bool | int | vector | `ba ^ ib` | `<0.000000, 0.000000, 0.000000>` |
| B0631 | `^` | bool | bool | int | `ba ^ bb` | `1` |
| B0633 | `^` | bool | bool | bool | `ba ^ bb` | `true` |
| B0634 | `^` | bool | bool | vector | `ba ^ bb` | `<0.000000, 0.000000, 0.000000>` |
| B0701 | `<<` | int | bool | int | `ia << bb` | `7` |
| B0703 | `<<` | int | bool | bool | `ia << bb` | `true` |
| B0704 | `<<` | int | bool | vector | `ia << bb` | `<0.000000, 0.000000, 0.000000>` |
| B0741 | `<<` | bool | int | int | `ba << ib` | `8` |
| B0743 | `<<` | bool | int | bool | `ba << ib` | `true` |
| B0744 | `<<` | bool | int | vector | `ba << ib` | `<0.000000, 0.000000, 0.000000>` |
| B0751 | `<<` | bool | bool | int | `ba << bb` | `1` |
| B0753 | `<<` | bool | bool | bool | `ba << bb` | `true` |
| B0754 | `<<` | bool | bool | vector | `ba << bb` | `<0.000000, 0.000000, 0.000000>` |
| B0821 | `>>` | int | bool | int | `ia >> bb` | `7` |
| B0823 | `>>` | int | bool | bool | `ia >> bb` | `true` |
| B0824 | `>>` | int | bool | vector | `ia >> bb` | `<0.000000, 0.000000, 0.000000>` |
| B0861 | `>>` | bool | int | int | `ba >> ib` | `0` |
| B0863 | `>>` | bool | int | bool | `ba >> ib` | `false` |
| B0864 | `>>` | bool | int | vector | `ba >> ib` | `<0.000000, 0.000000, 0.000000>` |
| B0871 | `>>` | bool | bool | int | `ba >> bb` | `1` |
| B0873 | `>>` | bool | bool | bool | `ba >> bb` | `true` |
| B0874 | `>>` | bool | bool | vector | `ba >> bb` | `<0.000000, 0.000000, 0.000000>` |
| B0936 | `==` | int | bool | int | `ia == bb` | `0` |
| B0937 | `==` | int | bool | float | `ia == bb` | `0` |
| B0938 | `==` | int | bool | bool | `ia == bb` | `false` |
| B0951 | `==` | float | bool | int | `fa == bb` | `0` |
| B0952 | `==` | float | bool | float | `fa == bb` | `0` |
| B0953 | `==` | float | bool | bool | `fa == bb` | `false` |
| B0966 | `==` | bool | float | int | `ba == fb` | `0` |
| B0967 | `==` | bool | float | float | `ba == fb` | `0` |
| B0968 | `==` | bool | float | bool | `ba == fb` | `false` |
| B0996 | `==` | vector | vector | int | `va == vb` | `0` |
| B0997 | `==` | vector | vector | float | `va == vb` | `0` |
| B0998 | `==` | vector | vector | bool | `va == vb` | `false` |
| B1026 | `!=` | int | bool | int | `ia != bb` | `1` |
| B1027 | `!=` | int | bool | float | `ia != bb` | `1` |
| B1028 | `!=` | int | bool | bool | `ia != bb` | `true` |
| B1041 | `!=` | float | bool | int | `fa != bb` | `1` |
| B1042 | `!=` | float | bool | float | `fa != bb` | `1` |
| B1043 | `!=` | float | bool | bool | `fa != bb` | `true` |
| B1056 | `!=` | bool | int | int | `ba != ib` | `1` |
| B1057 | `!=` | bool | int | float | `ba != ib` | `1` |
| B1058 | `!=` | bool | int | bool | `ba != ib` | `true` |
| B1061 | `!=` | bool | float | int | `ba != fb` | `1` |
| B1062 | `!=` | bool | float | float | `ba != fb` | `1` |
| B1063 | `!=` | bool | float | bool | `ba != fb` | `true` |
| B1091 | `!=` | vector | vector | int | `va != vb` | `1` |
| B1092 | `!=` | vector | vector | float | `va != vb` | `1` |
| B1093 | `!=` | vector | vector | bool | `va != vb` | `true` |
| B1121 | `<` | int | bool | int | `ia < bb` | `0` |
| B1122 | `<` | int | bool | float | `ia < bb` | `0` |
| B1123 | `<` | int | bool | bool | `ia < bb` | `false` |
| B1136 | `<` | float | bool | int | `fa < bb` | `0` |
| B1137 | `<` | float | bool | float | `fa < bb` | `0` |
| B1138 | `<` | float | bool | bool | `fa < bb` | `false` |
| B1151 | `<` | bool | int | int | `ba < ib` | `1` |
| B1152 | `<` | bool | int | float | `ba < ib` | `1` |
| B1153 | `<` | bool | int | bool | `ba < ib` | `true` |
| B1156 | `<` | bool | float | int | `ba < fb` | `1` |
| B1157 | `<` | bool | float | float | `ba < fb` | `1` |
| B1158 | `<` | bool | float | bool | `ba < fb` | `true` |
| B1161 | `<` | bool | bool | int | `ba < bb` | `0` |
| B1162 | `<` | bool | bool | float | `ba < bb` | `0` |
| B1163 | `<` | bool | bool | bool | `ba < bb` | `false` |
| B1191 | `<` | vector | vector | int | `va < vb` | `0` |
| B1192 | `<` | vector | vector | float | `va < vb` | `0` |
| B1193 | `<` | vector | vector | bool | `va < vb` | `false` |
| B1221 | `<=` | int | bool | int | `ia <= bb` | `0` |
| B1222 | `<=` | int | bool | float | `ia <= bb` | `0` |
| B1223 | `<=` | int | bool | bool | `ia <= bb` | `false` |
| B1236 | `<=` | float | bool | int | `fa <= bb` | `0` |
| B1237 | `<=` | float | bool | float | `fa <= bb` | `0` |
| B1238 | `<=` | float | bool | bool | `fa <= bb` | `false` |
| B1251 | `<=` | bool | int | int | `ba <= ib` | `1` |
| B1252 | `<=` | bool | int | float | `ba <= ib` | `1` |
| B1253 | `<=` | bool | int | bool | `ba <= ib` | `true` |
| B1256 | `<=` | bool | float | int | `ba <= fb` | `1` |
| B1257 | `<=` | bool | float | float | `ba <= fb` | `1` |
| B1258 | `<=` | bool | float | bool | `ba <= fb` | `true` |
| B1261 | `<=` | bool | bool | int | `ba <= bb` | `0` |
| B1262 | `<=` | bool | bool | float | `ba <= bb` | `0` |
| B1263 | `<=` | bool | bool | bool | `ba <= bb` | `false` |
| B1291 | `<=` | vector | vector | int | `va <= vb` | `0` |
| B1292 | `<=` | vector | vector | float | `va <= vb` | `0` |
| B1293 | `<=` | vector | vector | bool | `va <= vb` | `false` |
| B1321 | `>` | int | bool | int | `ia > bb` | `1` |
| B1322 | `>` | int | bool | float | `ia > bb` | `1` |
| B1323 | `>` | int | bool | bool | `ia > bb` | `true` |
| B1336 | `>` | float | bool | int | `fa > bb` | `1` |
| B1337 | `>` | float | bool | float | `fa > bb` | `1` |
| B1338 | `>` | float | bool | bool | `fa > bb` | `true` |
| B1351 | `>` | bool | int | int | `ba > ib` | `0` |
| B1352 | `>` | bool | int | float | `ba > ib` | `0` |
| B1353 | `>` | bool | int | bool | `ba > ib` | `false` |
| B1356 | `>` | bool | float | int | `ba > fb` | `0` |
| B1357 | `>` | bool | float | float | `ba > fb` | `0` |
| B1358 | `>` | bool | float | bool | `ba > fb` | `false` |
| B1361 | `>` | bool | bool | int | `ba > bb` | `1` |
| B1362 | `>` | bool | bool | float | `ba > bb` | `1` |
| B1363 | `>` | bool | bool | bool | `ba > bb` | `true` |
| B1391 | `>` | vector | vector | int | `va > vb` | `1` |
| B1392 | `>` | vector | vector | float | `va > vb` | `1` |
| B1393 | `>` | vector | vector | bool | `va > vb` | `true` |
| B1421 | `>=` | int | bool | int | `ia >= bb` | `1` |
| B1422 | `>=` | int | bool | float | `ia >= bb` | `1` |
| B1423 | `>=` | int | bool | bool | `ia >= bb` | `true` |
| B1436 | `>=` | float | bool | int | `fa >= bb` | `1` |
| B1437 | `>=` | float | bool | float | `fa >= bb` | `1` |
| B1438 | `>=` | float | bool | bool | `fa >= bb` | `true` |
| B1451 | `>=` | bool | int | int | `ba >= ib` | `0` |
| B1452 | `>=` | bool | int | float | `ba >= ib` | `0` |
| B1453 | `>=` | bool | int | bool | `ba >= ib` | `false` |
| B1456 | `>=` | bool | float | int | `ba >= fb` | `0` |
| B1457 | `>=` | bool | float | float | `ba >= fb` | `0` |
| B1458 | `>=` | bool | float | bool | `ba >= fb` | `false` |
| B1461 | `>=` | bool | bool | int | `ba >= bb` | `1` |
| B1462 | `>=` | bool | bool | float | `ba >= bb` | `1` |
| B1463 | `>=` | bool | bool | bool | `ba >= bb` | `true` |
| B1491 | `>=` | vector | vector | int | `va >= vb` | `1` |
| B1492 | `>=` | vector | vector | float | `va >= vb` | `1` |
| B1493 | `>=` | vector | vector | bool | `va >= vb` | `true` |
| B1521 | `&&` | int | int | int | `ia && ib` | `1` |
| B1522 | `&&` | int | int | float | `ia && ib` | `1` |
| B1523 | `&&` | int | int | bool | `ia && ib` | `true` |
| B1526 | `&&` | int | float | int | `ia && fb` | `1` |
| B1527 | `&&` | int | float | float | `ia && fb` | `1` |
| B1528 | `&&` | int | float | bool | `ia && fb` | `true` |
| B1531 | `&&` | int | vector | int | `ia && vb` | `1` |
| B1532 | `&&` | int | vector | float | `ia && vb` | `1` |
| B1533 | `&&` | int | vector | bool | `ia && vb` | `true` |
| B1536 | `&&` | int | string | int | `ia && sb` | `1` |
| B1537 | `&&` | int | string | float | `ia && sb` | `1` |
| B1538 | `&&` | int | string | bool | `ia && sb` | `true` |
| B1541 | `&&` | float | int | int | `fa && ib` | `1` |
| B1542 | `&&` | float | int | float | `fa && ib` | `1` |
| B1543 | `&&` | float | int | bool | `fa && ib` | `true` |
| B1546 | `&&` | float | float | int | `fa && fb` | `1` |
| B1547 | `&&` | float | float | float | `fa && fb` | `1` |
| B1548 | `&&` | float | float | bool | `fa && fb` | `true` |
| B1551 | `&&` | float | vector | int | `fa && vb` | `1` |
| B1552 | `&&` | float | vector | float | `fa && vb` | `1` |
| B1553 | `&&` | float | vector | bool | `fa && vb` | `true` |
| B1556 | `&&` | float | string | int | `fa && sb` | `1` |
| B1557 | `&&` | float | string | float | `fa && sb` | `1` |
| B1558 | `&&` | float | string | bool | `fa && sb` | `true` |
| B1561 | `&&` | bool | float | int | `ba && fb` | `1` |
| B1562 | `&&` | bool | float | float | `ba && fb` | `1` |
| B1563 | `&&` | bool | float | bool | `ba && fb` | `true` |
| B1566 | `&&` | bool | vector | int | `ba && vb` | `1` |
| B1567 | `&&` | bool | vector | float | `ba && vb` | `1` |
| B1568 | `&&` | bool | vector | bool | `ba && vb` | `true` |
| B1571 | `&&` | vector | int | int | `va && ib` | `1` |
| B1572 | `&&` | vector | int | float | `va && ib` | `1` |
| B1573 | `&&` | vector | int | bool | `va && ib` | `true` |
| B1576 | `&&` | vector | float | int | `va && fb` | `1` |
| B1577 | `&&` | vector | float | float | `va && fb` | `1` |
| B1578 | `&&` | vector | float | bool | `va && fb` | `true` |
| B1581 | `&&` | vector | bool | int | `va && bb` | `0` |
| B1582 | `&&` | vector | bool | float | `va && bb` | `0` |
| B1583 | `&&` | vector | bool | bool | `va && bb` | `false` |
| B1586 | `&&` | vector | vector | int | `va && vb` | `1` |
| B1587 | `&&` | vector | vector | float | `va && vb` | `1` |
| B1588 | `&&` | vector | vector | bool | `va && vb` | `true` |
| B1591 | `&&` | vector | string | int | `va && sb` | `1` |
| B1592 | `&&` | vector | string | float | `va && sb` | `1` |
| B1593 | `&&` | vector | string | bool | `va && sb` | `true` |
| B1596 | `&&` | string | int | int | `sa && ib` | `1` |
| B1597 | `&&` | string | int | float | `sa && ib` | `1` |
| B1598 | `&&` | string | int | bool | `sa && ib` | `true` |
| B1601 | `&&` | string | float | int | `sa && fb` | `1` |
| B1602 | `&&` | string | float | float | `sa && fb` | `1` |
| B1603 | `&&` | string | float | bool | `sa && fb` | `true` |
| B1606 | `&&` | string | vector | int | `sa && vb` | `1` |
| B1607 | `&&` | string | vector | float | `sa && vb` | `1` |
| B1608 | `&&` | string | vector | bool | `sa && vb` | `true` |
| B1611 | `&&` | string | string | int | `sa && sb` | `1` |
| B1612 | `&&` | string | string | float | `sa && sb` | `1` |
| B1613 | `&&` | string | string | bool | `sa && sb` | `true` |
| B1616 | `\|\|` | int | int | int | `ia \|\| ib` | `1` |
| B1617 | `\|\|` | int | int | float | `ia \|\| ib` | `1` |
| B1618 | `\|\|` | int | int | bool | `ia \|\| ib` | `true` |
| B1621 | `\|\|` | int | float | int | `ia \|\| fb` | `1` |
| B1622 | `\|\|` | int | float | float | `ia \|\| fb` | `1` |
| B1623 | `\|\|` | int | float | bool | `ia \|\| fb` | `true` |
| B1626 | `\|\|` | int | vector | int | `ia \|\| vb` | `1` |
| B1627 | `\|\|` | int | vector | float | `ia \|\| vb` | `1` |
| B1628 | `\|\|` | int | vector | bool | `ia \|\| vb` | `true` |
| B1631 | `\|\|` | int | string | int | `ia \|\| sb` | `1` |
| B1632 | `\|\|` | int | string | float | `ia \|\| sb` | `1` |
| B1633 | `\|\|` | int | string | bool | `ia \|\| sb` | `true` |
| B1636 | `\|\|` | float | int | int | `fa \|\| ib` | `1` |
| B1637 | `\|\|` | float | int | float | `fa \|\| ib` | `1` |
| B1638 | `\|\|` | float | int | bool | `fa \|\| ib` | `true` |
| B1641 | `\|\|` | float | float | int | `fa \|\| fb` | `1` |
| B1642 | `\|\|` | float | float | float | `fa \|\| fb` | `1` |
| B1643 | `\|\|` | float | float | bool | `fa \|\| fb` | `true` |
| B1646 | `\|\|` | float | bool | int | `fa \|\| bb` | `1` |
| B1647 | `\|\|` | float | bool | float | `fa \|\| bb` | `1` |
| B1648 | `\|\|` | float | bool | bool | `fa \|\| bb` | `true` |
| B1651 | `\|\|` | float | vector | int | `fa \|\| vb` | `1` |
| B1652 | `\|\|` | float | vector | float | `fa \|\| vb` | `1` |
| B1653 | `\|\|` | float | vector | bool | `fa \|\| vb` | `true` |
| B1656 | `\|\|` | float | string | int | `fa \|\| sb` | `1` |
| B1657 | `\|\|` | float | string | float | `fa \|\| sb` | `1` |
| B1658 | `\|\|` | float | string | bool | `fa \|\| sb` | `true` |
| B1661 | `\|\|` | bool | int | int | `ba \|\| ib` | `1` |
| B1662 | `\|\|` | bool | int | float | `ba \|\| ib` | `1` |
| B1663 | `\|\|` | bool | int | bool | `ba \|\| ib` | `true` |
| B1666 | `\|\|` | bool | float | int | `ba \|\| fb` | `1` |
| B1667 | `\|\|` | bool | float | float | `ba \|\| fb` | `1` |
| B1668 | `\|\|` | bool | float | bool | `ba \|\| fb` | `true` |
| B1671 | `\|\|` | bool | vector | int | `ba \|\| vb` | `1` |
| B1672 | `\|\|` | bool | vector | float | `ba \|\| vb` | `1` |
| B1673 | `\|\|` | bool | vector | bool | `ba \|\| vb` | `true` |
| B1676 | `\|\|` | bool | string | int | `ba \|\| sb` | `1` |
| B1677 | `\|\|` | bool | string | float | `ba \|\| sb` | `1` |
| B1678 | `\|\|` | bool | string | bool | `ba \|\| sb` | `true` |
| B1681 | `\|\|` | vector | int | int | `va \|\| ib` | `1` |
| B1682 | `\|\|` | vector | int | float | `va \|\| ib` | `1` |
| B1683 | `\|\|` | vector | int | bool | `va \|\| ib` | `true` |
| B1686 | `\|\|` | vector | float | int | `va \|\| fb` | `1` |
| B1687 | `\|\|` | vector | float | float | `va \|\| fb` | `1` |
| B1688 | `\|\|` | vector | float | bool | `va \|\| fb` | `true` |
| B1691 | `\|\|` | vector | bool | int | `va \|\| bb` | `1` |
| B1692 | `\|\|` | vector | bool | float | `va \|\| bb` | `1` |
| B1693 | `\|\|` | vector | bool | bool | `va \|\| bb` | `true` |
| B1696 | `\|\|` | vector | vector | int | `va \|\| vb` | `1` |
| B1697 | `\|\|` | vector | vector | float | `va \|\| vb` | `1` |
| B1698 | `\|\|` | vector | vector | bool | `va \|\| vb` | `true` |
| B1701 | `\|\|` | vector | string | int | `va \|\| sb` | `1` |
| B1702 | `\|\|` | vector | string | float | `va \|\| sb` | `1` |
| B1703 | `\|\|` | vector | string | bool | `va \|\| sb` | `true` |
| B1706 | `\|\|` | string | int | int | `sa \|\| ib` | `1` |
| B1707 | `\|\|` | string | int | float | `sa \|\| ib` | `1` |
| B1708 | `\|\|` | string | int | bool | `sa \|\| ib` | `true` |
| B1711 | `\|\|` | string | float | int | `sa \|\| fb` | `1` |
| B1712 | `\|\|` | string | float | float | `sa \|\| fb` | `1` |
| B1713 | `\|\|` | string | float | bool | `sa \|\| fb` | `true` |
| B1716 | `\|\|` | string | bool | int | `sa \|\| bb` | `1` |
| B1717 | `\|\|` | string | bool | float | `sa \|\| bb` | `1` |
| B1718 | `\|\|` | string | bool | bool | `sa \|\| bb` | `true` |
| B1721 | `\|\|` | string | vector | int | `sa \|\| vb` | `1` |
| B1722 | `\|\|` | string | vector | float | `sa \|\| vb` | `1` |
| B1723 | `\|\|` | string | vector | bool | `sa \|\| vb` | `true` |
| B1726 | `\|\|` | string | string | int | `sa \|\| sb` | `1` |
| B1727 | `\|\|` | string | string | float | `sa \|\| sb` | `1` |
| B1728 | `\|\|` | string | string | bool | `sa \|\| sb` | `true` |

### OK блок C

| id | op | lhs | rhs | ctx | expr | print_value |
|---|---|---|---|---|---|---|
| C0001 | `-` | bool |  | int | `-ba` | `-1` |
| C0002 | `-` | bool |  | float | `-ba` | `-1` |
| C0003 | `-` | bool |  | bool | `-ba` | `true` |
| C0036 | `~` | float |  | int | `~fa` | `-1089470465` |
| C0038 | `~` | float |  | bool | `~fa` | `true` |
| C0041 | `~` | bool |  | int | `~ba` | `-2` |
| C0043 | `~` | bool |  | bool | `~ba` | `true` |
| C0046 | `~` | vector |  | int | `~va` | `-786210761` |
| C0048 | `~` | vector |  | bool | `~va` | `true` |
| C0051 | `~` | string |  | int | `~sa` | `-1820102185` |
| C0053 | `~` | string |  | bool | `~sa` | `true` |
| C0056 | `++prefix` | float |  | int | `++fa` | `8.5` |
| C0057 | `++prefix` | float |  | float | `++fa` | `8.5` |
| C0058 | `++prefix` | float |  | bool | `++fa` | `8.5` |
| C0061 | `++prefix` | bool |  | int | `++ba` | `true` |
| C0062 | `++prefix` | bool |  | float | `++ba` | `true` |
| C0063 | `++prefix` | bool |  | bool | `++ba` | `true` |
| C0069 | `++prefix` | vector |  | vector | `++va` | `<0.000000, 0.000000, 0.000000>` |
| C0075 | `++prefix` | string |  | string | `++sa` | `bc` |
| C0076 | `--prefix` | float |  | int | `--fa` | `6.5` |
| C0077 | `--prefix` | float |  | float | `--fa` | `6.5` |
| C0078 | `--prefix` | float |  | bool | `--fa` | `6.5` |
| C0081 | `--prefix` | bool |  | int | `--ba` | `false` |
| C0082 | `--prefix` | bool |  | float | `--ba` | `false` |
| C0083 | `--prefix` | bool |  | bool | `--ba` | `false` |
| C0089 | `--prefix` | vector |  | vector | `--va` | `<-0.000000, 0.000000, 2.000015>` |
| C0095 | `--prefix` | string |  | string | `--sa` | `` |
| C0099 | `++postfix` | vector |  | vector | `va++` | `<0.000000, 0.000000, 0.000000>` |
| C0105 | `++postfix` | string |  | string | `sa++` | `bc` |
| C0106 | `--postfix` | bool |  | int | `ba--` | `false` |
| C0107 | `--postfix` | bool |  | float | `ba--` | `false` |
| C0108 | `--postfix` | bool |  | bool | `ba--` | `false` |
| C0114 | `--postfix` | vector |  | vector | `va--` | `<-0.000000, 0.000000, 2.000015>` |
| C0120 | `--postfix` | string |  | string | `sa--` | `` |

### OK блок D

| id | op | lhs | rhs | ctx | expr | print_value |
|---|---|---|---|---|---|---|
| D0001 | `+=` | int | int | int | `ia += ib` | `10` |
| D0002 | `+=` | int | bool | int | `ia += bb` | `7` |
| D0005 | `+=` | float | float | float | `fa += fb` | `10` |
| D0006 | `+=` | float | bool | float | `fa += bb` | `7.5` |
| D0009 | `+=` | bool | int | bool | `ba += ib` | `true` |
| D0010 | `+=` | bool | float | bool | `ba += fb` | `true` |
| D0011 | `+=` | bool | bool | bool | `ba += bb` | `true` |
| D0022 | `-=` | int | int | int | `ia -= ib` | `4` |
| D0023 | `-=` | int | bool | int | `ia -= bb` | `7` |
| D0026 | `-=` | float | float | float | `fa -= fb` | `5` |
| D0027 | `-=` | float | bool | float | `fa -= bb` | `7.5` |
| D0030 | `-=` | bool | int | bool | `ba -= ib` | `true` |
| D0031 | `-=` | bool | float | bool | `ba -= fb` | `true` |
| D0032 | `-=` | bool | bool | bool | `ba -= bb` | `true` |
| D0044 | `*=` | int | int | int | `ia *= ib` | `21` |
| D0045 | `*=` | int | float | int | `ia *= fb` | `14` |
| D0046 | `*=` | int | bool | int | `ia *= bb` | `0` |
| D0049 | `*=` | float | float | float | `fa *= fb` | `18.75` |
| D0050 | `*=` | float | bool | float | `fa *= bb` | `0` |
| D0053 | `*=` | bool | int | bool | `ba *= ib` | `true` |
| D0054 | `*=` | bool | float | bool | `ba *= fb` | `true` |
| D0055 | `*=` | bool | bool | bool | `ba *= bb` | `false` |
| D0068 | `/=` | int | int | int | `ia /= ib` | `2` |
| D0069 | `/=` | int | float | int | `ia /= fb` | `3` |
| D0070 | `/=` | int | bool | int | `ia /= bb` | `7` |
| D0073 | `/=` | float | float | float | `fa /= fb` | `3` |
| D0074 | `/=` | float | bool | float | `fa /= bb` | `7.5` |
| D0077 | `/=` | bool | int | bool | `ba /= ib` | `false` |
| D0078 | `/=` | bool | float | bool | `ba /= fb` | `false` |
| D0079 | `/=` | bool | bool | bool | `ba /= bb` | `true` |
| D0117 | `&=` | int | float | int | `ia &= fb` | `2` |
| D0118 | `&=` | int | bool | int | `ia &= bb` | `0` |
| D0126 | `&=` | bool | int | bool | `ba &= ib` | `true` |
| D0127 | `&=` | bool | float | bool | `ba &= fb` | `false` |
| D0140 | `\|=` | int | float | int | `ia \|= fb` | `7` |
| D0141 | `\|=` | int | bool | int | `ia \|= bb` | `7` |
| D0149 | `\|=` | bool | int | bool | `ba \|= ib` | `true` |
| D0150 | `\|=` | bool | float | bool | `ba \|= fb` | `true` |
| D0163 | `^=` | int | float | int | `ia ^= fb` | `5` |
| D0164 | `^=` | int | bool | int | `ia ^= bb` | `7` |
| D0172 | `^=` | bool | int | bool | `ba ^= ib` | `true` |
| D0173 | `^=` | bool | float | bool | `ba ^= fb` | `true` |
| D0174 | `^=` | bool | bool | bool | `ba ^= bb` | `true` |
| D0187 | `<<=` | int | int | int | `ia <<= ib` | `56` |
| D0188 | `<<=` | int | float | int | `ia <<= fb` | `28` |
| D0189 | `<<=` | int | bool | int | `ia <<= bb` | `7` |
| D0197 | `<<=` | bool | int | bool | `ba <<= ib` | `true` |
| D0198 | `<<=` | bool | float | bool | `ba <<= fb` | `true` |
| D0199 | `<<=` | bool | bool | bool | `ba <<= bb` | `true` |
| D0212 | `>>=` | int | float | int | `ia >>= fb` | `1` |
| D0213 | `>>=` | int | bool | int | `ia >>= bb` | `7` |
| D0221 | `>>=` | bool | int | bool | `ba >>= ib` | `false` |
| D0222 | `>>=` | bool | float | bool | `ba >>= fb` | `false` |
| D0223 | `>>=` | bool | bool | bool | `ba >>= bb` | `true` |
| D0240 | `=` | bool | float | bool | `ba = fb` | `true` |

### OK блок E

| id | op | lhs | rhs | ctx | expr | print_value |
|---|---|---|---|---|---|---|
| E0023 | `=` | vector | int | float | `v[0] = 5` | `5` |
| E0024 | `=` | vector | float | float | `v[0] = 5.5` | `5.5` |
| E0025 | `=` | vector | bool | float | `v[0] = true` | `1` |
| E0029 | `=` | vector | int | float | `v[1] = 5` | `5` |
| E0032 | `[]` | vector | int | float | `v[i] (i=3)` | `0` |
| E0033 | `control` | vector |  | float | `x = v[0]; x += 1; v[0] = x;` | `2` |
| E0034 | `+` | float | float | float | `v[0] + v[1]` | `3` |
| E0035 | `<` | float | float | bool | `v[0] < v[1]` | `true` |
| E0036 | `==` | float | float | bool | `v[0] == v[1]` | `false` |


## Файлы

- `results/results.tsv` — все 2262 кейса (id, block, operator, типы, expr, result_kind, print_value, error_line, error_text, error_raw, time_s, case_dir, run_id, batch_size, log_path)
- `results/compile_errors.tsv` / `compile_errors.md` — полный список ошибок с точным SCRIPT(E)
- `results/ok_values.tsv` — все OK-значения
- `results/unexpected.tsv` — расхождения с expected-эвристикой
- `cases.json`, `cases.jsonl`, `cases.tsv` — матрица кейсов
- `scripts/matrix_gen.py`, `scripts/matrix_worker.py`, `scripts/matrix_summary.py`
- `w<i>/profiles/<run_id>/script_*.log`, `w<i>/runs/<run_id>.console.log` — логи батчей


## Валидация одиночными прогонами

Выполнена стратифицированная проверка (1 кейс = 1 PBO = 1 запуск сервера, без батчей, 4 воркера):
**244 кейса** (198 COMPILE-ERR + 46 OK), **242/244 совпало**; **198/198 COMPILE-ERR совпали**
по `result_kind`, точному `error_text` и содержимому строки исходника (включая все редкие категории:
`Internal compiler error` 30/30, `Syntax error` 52/52, `Can't find variable` 18/18, `~ illegal` 12/12,
`Bad type` 5/5, `Operator ... array accessor` все, `Index/Subscript out of range` все; для частых
категорий — случайные выборки >=2 по подкатегориям `Incompatible parameter '@f/@m/@s/@v/<var>`,
`Can't condition`, `Unknown operator`).

**2 расхождения** — только `print_value` в `C0046 ~va` и `C0051 ~sa`: `result_kind=OK` совпадает,
но значения недетерминированы (UB: битовое `~` от указателя/памяти; 3 одиночных прогона дают разные
числа, тогда как `~fa` детерминирован). Это не каскадная ошибка классификации; `COMPILE-ERR`/`OK`
и тексты ошибок совпали полностью. В `results.tsv` добавлена колонка `validation`
(`single-match` / `single-mismatch:nondet-ub(print_value)`); подробности —
`results/validation_summary.md` и `results/validation.tsv` (артефакты прогонов:
`/tmp/opencode/operators-matrix-validation-20261222-053349/`). Батч-результаты `OK`/`COMPILE-ERR`
оставлены без изменений; для C0046/C0051 значение `print_value` помечено как run-dependent UB.
