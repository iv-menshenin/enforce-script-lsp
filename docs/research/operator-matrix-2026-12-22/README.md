# Калибровка операторов Enforce Script (DayZServer 1.30): исследование и план работ

**Дата**: 2026-12-22 · **Движок**: DayZServer 1.30.164484.93 (Linux) ·
**Связанные документы**: `docs/research/operator-usage.md` (греп ванильных скриптов),
`feedback/2026-12-22-percent-float-assignment-not-flagged.md` (исходный баг),
`feedback/2026-12-22-operator-type-matrix-calibration.md` (краткий отчёт-фидбэк),
`summary.md` (приложение: все OK-значения и сырые матрицы).

## 1. Методика

| Параметр | Значение |
|---|---|
| Стенд | изолированный `DayZServer` 1.30, 4 воркера: порты `2033–2036`, `instanceId` `77–80`, `shardId` `pcts00..03` |
| Изоляция | temp-корень `/tmp/opencode/operators-matrix-20261222-051715/`, свои `sweepDZ.cfg`/`profiles`, временный PBO-мод `@PercentSweepTmp0..3` (симлинки в `DayZServer/`, удалены после), `verifySignatures=0`, `ulimit -c 0`; рабочий сервер 2302 и клиент не затрагивались |
| Тестовый мод | `4_World/PercentSweep.c` (класс `PercentSweepCase.Run()`) + `5_Mission/PercentSweepMission.c` (`modded class MissionServer.OnInit()`), PBO собирался Python-writer'ом без AddonBuilder (14 мс) |
| Типы | `int`, `float`, `bool`, `vector`, `string` |
| Контексты-получатели | `int`, `float`, `bool`, `vector`, `string` (`T res; res = <expr>;`) — контексты `return`/аргумент сгруппированы с присваиванием (правило: упало на `return a % b` ⇒ считаем невалидным и `res = a % b`) |
| Блоки | A `%` 5×5×5 (125); B остальные 17 бинарных по TEST-парам × 5 контекстов (1730); C унарные `- + ! ~` и `++/--` prefix/postfix (120); D `op=` и `=` (250); E `vector[i]` (37) |
| Исключения | KNOWN-GOOD пары взяты из `docs/research/operator-usage.md` (встречаются в ванильных скриптах) |
| Исполнение | 2262 кейса; батчи по 30 кейсов на запуск, затем **валидация одиночными прогонами** (1 кейс = 1 PBO = 1 сервер): 244 кейса |
| Печать результата | `Print("result: " + res)` — работает для всех 5 типов: `result: 7` / `7.5` / `true` / `abc` / `<1.000000, 2.000000, 3.000000>` |
| Артефакты | `/tmp/opencode/operators-matrix-20261222-051715/results/{results.tsv,validation.tsv,validate_summary.md,ok_values.tsv,compile_errors.tsv}`; скрипты `scripts/{matrix_gen.py,matrix_worker.py,make_pbo.py}` |

## 2. Счётчики

| Всего | OK | COMPILE-ERR | RUNTIME-ERR | TIMEOUT |
|---|---|---|---|---|
| 2262 | 442 | 1820 | 0 | 0 |

| Блок | Кейсов | OK | COMPILE-ERR | RUNTIME-ERR | TIMEOUT |
|---|---|---|---|---|---|
| A `%` | 125 | 12 | 113 | 0 | 0 |
| B бинарные | 1730 | 332 | 1398 | 0 | 0 |
| C унарные/`++/--` | 120 | 34 | 86 | 0 | 0 |
| D `op=`/`=` | 250 | 55 | 195 | 0 | 0 |
| E `vector[i]` | 37 | 9 | 28 | 0 | 0 |

**Валидация одиночными прогонами**: 244 кейса (198 COMPILE-ERR + 46 OK). Совпало 242/244:
**198/198 COMPILE-ERR совпали** (kind + точный текст ошибки + содержимое строки исходника);
44/46 OK совпали по `print_value`; 2 расхождения — только недетерминированные значения
`~vector`/`~string` (UB, меняются от запуска к запуску; kind=OK везде). Все 30 `Internal
compiler error`, 52 `Syntax error`, 18 `Can't find variable`, 12 `~ illegal`, 5 `Bad type`,
все `Operator ... array accessor` и OOB-ошибки проверены одиночно целиком.
Вывод: классификация OK/ERR и тексты ошибок матрицы достоверны.

## 3. Сводка находок

### 3.1 `%` (главный фикс)

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | OK `1` | ERR `Unknown operator '%'` | OK `0` | ERR | ERR |
| **float** | ERR `Unknown operator '%'` | ERR | ERR | ERR | ERR |
| **bool** | OK `1` | ERR | OK `0` | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

| Контекст получателя | Результат |
|---|---|
| `int` | OK (`7%3=1`) |
| `float` | **ERR `Unknown operator '%'`** для всех валидных пар `int/bool` (исходный баг) |
| `bool` | OK (truthiness: `1 → true`, `0 → false`) |
| `vector` | OK, но значение **нулевой вектор `Z`** (int→vector) |
| `string` | ERR (`Incompatible parameter`) |

| Особенность | Факт |
|---|---|
| `%=` | `Syntax error` во всех 5×5 комбинациях (даже `ia %= ib`), в т.ч. `v[0] %= 1` |
| `int % false` | `0` (деление на 0 в `%` молча даёт 0) |
| `float`-операнд | `Unknown operator '%'` при любом контексте |

### 3.2 Бинарные операторы (кроме `%`)

Полные матрицы 5×5 по каждому оператору — раздел 4.1. Сводка:

| Оператор | Валидные операнды (сверх KNOWN-GOOD) | Контексты результата | Семантика / примечания |
|---|---|---|---|
| `+`, `-` | `bool` с `int/float/bool` | IFBV | bool = 0/1; `vector ± scalar` ERR; `string -` ERR |
| `*` | `bool` с `int/float/bool` | IFBV | `vector * scalar/vector` KNOWN-GOOD; `string *` ERR |
| `/` | `bool` с `int/float/bool` | IFBV | **`vector / *` ERR** (`Unknown operator '/'`); `string /` ERR; деление на `false` — UB |
| `& \| ^ << >>` | `int`/`bool` между собой (float-операнд ERR) | IBV (не F) | float-контекст → ERR; `bool` = int; `vector`-операнд ERR |
| `== !=` | `int/float/bool` между собой; `vector`/`vector`; `string`/`string` | IFB (не V/S) | сравнения `vector` с `vector` KNOWN-GOOD; `vector` со скаляром ERR |
| `< <= > >=` | `int/float/bool` между собой; **`vector`/`vector`** | IFB | `vector < vector` даёт bool по непрозрачной семантике (`<1,2,3> > <4,5,6>` → true) |
| `&& \|\|` | **любые пары типов** (int/float/bool/vector/string) | IFB | truthiness: vector/непустая string — истинны; в ctx `vector`/`string` → `Can't condition to non numeric type` |

| Контекстная конверсия | Факт компилятора |
|---|---|
| числовой результат (int/float) в `vector` | компилируется, значение — **нулевой вектор `Z`** (для `vector res; res = <expr>;`) |
| булев результат (сравнения, `&&/||`) в `vector`/`string` | ERR `Can't condition to non numeric type` |
| числовой/булев результат в `string` | ERR `Incompatible parameter` |
| `vector res; res = ia;` vs `vector va = "1 2 3"; va = ia;` | **уточнено W5**: init/assign-uninit/assign-init ведут себя одинаково (K2): `vector ← только vector`; приём `Z` для числового/строкового результата включается только для **результата бинарного оператора** (`res = ia % ib;`, `res = a + b;`), а не для прямой переменной (`va = ia;` → ERR) |

### 3.3 Унарные и `++/--`

| Оператор | int | float | bool | vector | string | Примечание |
|---|---|---|---|---|---|---|
| `-x` | KNOWN-GOOD | KNOWN-GOOD | OK (`-1`/`0`) | KNOWN-GOOD | ERR `Bad type` | |
| `+x` | ERR `Syntax error` | ERR | ERR | ERR | ERR | унарного `+` в Enforce нет |
| `!x` | KNOWN-GOOD | KNOWN-GOOD | KNOWN-GOOD | KNOWN-GOOD | KNOWN-GOOD | |
| `~x` | KNOWN-GOOD | OK в ctx int/bool (UB `-1089470465`), ERR в ctx float/vector/string (`illegal`) | OK в ctx int (`-2`), ERR в ctx float/vector/string | OK в ctx int (UB), ERR в ctx float/vector/string | OK в ctx int (UB), ERR в ctx float/vector/string | UB для не-int |
| `++/--` prefix | KNOWN-GOOD | OK (8.5/6.5) в ctx int/float/bool | OK в ctx int/float/bool | OK только в ctx vector (`++`→`Z`, `--`→`<-0,0,2.000015>`) | OK только в ctx string (`++`→`bc`, `--`→`""`) | мусорная семантика для vector/string |
| `++/--` postfix | KNOWN-GOOD (int/float); `bool++` KNOWN-GOOD, `bool--` OK | как prefix | `bool--` OK в ctx int/float/bool | OK только в ctx vector (мусор) | OK только в ctx string (мусор) | в прочих ctx — `Can't find variable`/`Incompatible parameter` |

### 3.4 Присваивания `op=` и `=`

| LHS \ RHS | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** `+= -= *= /=` | OK | OK | OK | ERR | ERR |
| **int** bitwise `&= \|= ^= <<= >>=` | OK | **OK** | **OK** | ERR | ERR |
| **float** `+= -= *= /=` | OK | OK | OK | ERR | ERR |
| **float** bitwise `&= \|= ^= <<= >>=` | **ICE 11363** | **ICE 11363** | **ICE 11363** | ERR | ERR |
| **bool** `+= -= *= /=` | OK | OK | OK | ERR | ERR |
| **bool** bitwise `&= \|= ^= <<= >>=` | OK | OK | OK | ERR | ERR |
| **vector** `+=` | ERR | ERR | ERR | OK (KNOWN-GOOD) | ERR |
| **vector** `-=` | ERR | ERR | ERR | OK (KNOWN-GOOD) | ERR |
| **vector** `*= /= &= \|= ^= <<= >>=` | ERR | ERR | ERR | **ICE 11363** (same-type; прочие ERR) | ERR |
| **string** `+=` | ERR | ERR | ERR | ERR | OK (KNOWN-GOOD) |
| **string** `*= /= &= \|= ^= <<= >>=` | ERR | ERR | ERR | ERR | **ICE 11363** (same-type) |
| **`%=`** | Syntax error | Syntax error | Syntax error | Syntax error | Syntax error |

| Простое `=` (сверх KNOWN-GOOD и same-type) | Факт |
|---|---|
| `bool = float` | OK (`2.5 → true`) |
| `vector = int/float/bool/string`, `int/float = vector/string`, `string = не-string`, `vector = string` | ERR |

### 3.5 `vector[i]`

| Конструкция | Результат | Семантика/ошибка |
|---|---|---|
| `v[0] += -= *= /= &= \|= ^= <<= >>= 1/1.5` | COMPILE-ERR | `Operator '<op>' not supported with array accessor [] (TODO)` |
| `v[0] %= 1` | COMPILE-ERR | `Syntax error` (оператора `%=` нет) |
| `v[0]++`, `v[0]--` | COMPILE-ERR | `Operator '++'/'--' is not supported on temporary values (TODO)`; `v[2]++` → `Index out of range (1 >= 2) 'v'` |
| `v[0] = int/float` | OK | `5` / `5.5` |
| `v[0] = bool` | OK | `true` → `1` |
| `v[0] = string` | COMPILE-ERR | `Incompatible parameter 'v'` |
| `v[3]` (константа) | COMPILE-ERR | `Subscript out of range on variable v` |
| `v[i]` (`int i = 3`, динамика) | OK | молча возвращает `0` |
| `x = v[0]; x += 1; v[0] = x;` | OK | `2` (через float-переменную работает) |
| `v[0] + v[1]`, `v[0] < v[1]`, `v[0] == v[1]` | OK | `3`, `true`, `false` |
| `v[0] % v[1]` | COMPILE-ERR | `Unknown operator '%'` (float-операнды) |

### 3.6 Все уникальные ошибки компиляции (48 текстов)

| Кол-во | Текст ошибки / класс | Смысл |
|---:|---|---|
| 1112 | `Incompatible parameter '<var>/@m00/@v00/@s00/@f00'` | несовместимый RHS/LHS в операторе/контексте (`%` со string/vector, `op=` с неверным типом, `=` с несовместимым типом, `string`-контекст для чисел) |
| 318 | `Can't condition to non numeric type` | булев результат (сравнение/`&&/||`) в контексте variable/string |
| 249 | `Unknown operator '<op>'` | `%` с float, `vector /`, `string - * /`, bitwise с float, `vector %` |
| 52 | `Syntax error` | унарный `+x`, `%=` (везде) |
| 30 | `Internal compiler error ... enf_scriptcompiler.cpp : 11363` | compound на `float` LHS (bitwise) и `vector`/`string` LHS (`*= /= &= |= ^= <<= >>=`) |
| 20 | `Operator '<op>' not supported with array accessor [] (TODO)` | `v[i] op= ...` |
| 12 | `'~' : illegal on operands of type '<ctx>'` | `~` в контексте `float`/`vector`/`string` |
| 18 | `Can't find variable 'va'/'sa'/'ba'` | постфиксные `++/--` на string/vector/bool в чужих контекстах |
| 5 | `Bad type 'sa'` | унарный `-` на string |
| 2 | `Operator '++/--' is not supported on temporary values (TODO)` | `v[0]++/--` |
| 1+1 | `Index out of range` / `Subscript out of range` | `v[2]++` / `v[3]` const |
| 1 | `Incompatible parameter 'v'` | `v[0] = "1 2 3"` |

### 3.7 Главные неожиданности (вне классических KNOWN-GOOD)

| Находка | Комментарий |
|---|---|
| `&&`/`||` работают для любых типов операндов | truthiness для vector/string; ожидали bool/int only |
| `vector < vector`, `bool < int` компилируются | компилятор разрешает почти все сравнения в IFB-контекстах |
| числовой результат в `vector` → `Z` | результат **бинарного оператора** (`res = ia % ib;`, `res = a + b;`, `res = ia & ib;`) в `vector`-контексте компилируется и даёт нулевой вектор `Z`; прямое присваивание переменной (`va = ib;`) и `vector res = 7;` — ERR `Incompatible parameter` (K2) |
| `bool = float` валидно | `2.5 → true` |
| `int &= float` (и другие bitwise-compound) валидны | float усекается/конвертируется; `float` LHS с теми же операторами → ICE 11363 |
| `~float/vector/string` компилируется в int/bool-контексте | возвращает мусор/UB (недетерминированно — подтверждено одиночными повторами) |
| `++string`/`++vector` компилируются в своём контексте | мусорная семантика (`"abc"` → `"bc"`, vector → `Z`/странный vector) |
| `v[0] = true` | компилируется, значение `1` |
| `v[i]` динамический OOB | компилируется, молча `0` |
| `%=` отсутствует в языке | `Syntax error` всегда; в ваниле/Expansion/dayz-devaliada 0 вхождений |

## 4. Полные матрицы (блоки A–E)

> Легенда матриц B–D: в ячейке — буквы контекстов, где результат OK: `I`=int, `F`=float,
> `B`=bool, `V`=vector, `S`=string; `ERR` — все 5 контекстов COMPILE-ERR; `-` — пара
> исключена как KNOWN-GOOD. Для A приведены 5 отдельных матриц по контекстам.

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

## 5. Валидация одиночными прогонами (сводка)

| Категория | Проверено | Совпало | Расхождений |
|---|---:|---:|---:|
| `Internal compiler error` | 30 | 30 | 0 |
| `Syntax error` | 52 | 52 | 0 |
| `Can't find variable` | 18 | 18 | 0 |
| `'~' : illegal on operands` | 12 | 12 | 0 |
| `Bad type` | 5 | 5 | 0 |
| `Operator ... array accessor` | 20 | 20 | 0 |
| `Operator ... temporary values` | 2 | 2 | 0 |
| OOB (`Index/Subscript out of range`) | 2 | 2 | 0 |
| `Unknown operator` (выборка по операторам) | 43 | 43 | 0 |
| `Incompatible parameter` (по подкатегориям) | 10 | 10 | 0 |
| `Can't condition to non numeric type` | 2 | 2 | 0 |
| OK (стратифицированно + все `~`) | 46 | 44 | 2 (UB `~vector`/`~string`) |
| **Итого** | **244** | **242** | **2 (только UB-значения)** |

Детали: `validation_summary.md`. Среднее одиночного запуска: COMPILE-ERR 6.18 с, OK 16.81 с.

## 6. План работ

| # | Задача | Что делаем (конкретно) | Файлы | Проверка | Статус |
|---|---|---|---|---|---|
| W1 | `%` в float-операнде/контексте (фидбэк `percent-float-assignment`) | 1) В `analyze_expression` для `Binary(%)`: если тип любого операнда известен и не `int`/`bool` → ERROR `Unknown operator '%'`; 2) в точках контекста (initializer/assignment/return/arg) если RHS — `%`-выражение (прямое) и ожидаемый тип `float` → ERROR `Unknown operator '%'` с подсказкой `Math.ModFloat(x, y)`; 3) проверить/закрепить тестом, что `%=` даёт parse error (лексер/парсер его не поддерживает); 4) не ломать `int/bool`-контексты (`int x = ia % ib;` валиден) | `src/semantic.rs` | unit-тесты на все пары + E2E на pre-fix `HearthsideIndoorHeating.c:396` (client/server) | ✅ |
| W2 | `vector[i]` | 1) `expr_type_ref(Index)` для `vector` → `float`; 2) `Index` как LHS составного присваивания (`v[i] += ...`) → ERROR `Operator '<op>' not supported with array accessor []`; 3) `v[i]++/--` → ERROR `Operator '++/--' is not supported on temporary values`; 4) константный индекс `<0`/`>=3` для vector → ERROR `Subscript out of range`; 5) `v[0] = string` → ERROR (через `types_compatible`), `v[0] = int/float/bool` OK; динамический индекс не флагуем (компилятор молча 0) | `src/semantic.rs` | unit-тесты E0001–E0037 + E2E на фикстуре | ✅ |
| W3 | Compound `op=` / ICE | 1) Валидация `Binary` с `op=` по матрице калибровки: `float` LHS с `&= |= ^= <<= >>=` → ERROR (ICE); `vector`/`string` LHS with `*= /= &= |= ^= <<= >>=` → ERROR (ICE); invalid RHS (`vector/string` в int/float/string LHS, `string += не-string`, `vector += не-vector` и т.п.) → ERROR; 2) `int`/`bool` LHS bitwise compound с float/bool RHS — валидны; `int`/`float`/`bool` LHS `+= -= *= /=` с int/float/bool RHS — валидны; 3) `%=` — parse error (см. W1); 4) простое `=`: `bool = float` OK, `vector = scalar` — уточнить по W5.1 | `src/semantic.rs` | unit-тесты D-матрицы + E2E регрессия | ✅ |
| W4 | Унарные | 1) `+x` — убедиться, что парсер уже даёт ошибку; если нет — ERROR `Syntax error`-эквивалент; 2) `-string` → ERROR (`Bad type`), `-bool` — OK; 3) `~`: `int` — OK; `float/bool/vector/string` в ctx `int`/`bool` компилируется (UB) — не флагать/опционально warning; в ctx `float`/`vector`/`string` → ERROR `illegal on operands of type '<ctx>'`; 4) `string/vector ++/--` — компилируется только в своём контексте (мусор) | `src/semantic.rs`, `src/parser.rs` (если нужно) | unit-тесты C-матрицы | ✅ |
| W5 | Выравнивание type-checker | 1) **Мини-калибровка** расхождения `vector res; res = int;` vs `vector va = "1 2 3"; va = int;` (+ `vector res; res = float/bool;`, `string res; res = int;`, `bool res; res = float;`, `ba = fb;` — инициализированная/нет) — 6–8 кейсов, 1–2 мин; 2) `&&`/`||`: любые типы операндов в ctx int/float/bool — не ругаться; bool-результат в ctx vector/string → ERROR `Can't condition to non numeric type`; 3) сравнения: `vector` с `vector` — OK; `int/float/bool` между собой — OK; `vector` со скаляром — ERR; `string` в ctx vector/string для сравнений — ERR; 4) битовые/сдвиги: `float`-операнд → ERR; ctx `float` → ERR; `int`/`bool` — OK; 5) `~`/unary — см. W4; 6) `bool`-арифметика (`bool + int` и т.п.) — OK; `int/bool` compound с float/bool RHS — OK; 7) `string` в числовых/булевых контекстах и `string` compound — ERR; 8) `types_compatible`: `bool = float` OK; вектор-контекст — по результату W5.1 | `src/semantic.rs` | unit-тесты по всем пунктам + E2E регрессия `dayz-devaliada` (client/server) | ✅ |
| W6 | Документация и отчёт | 1) обновить `README.md`/`AGENTS.md` (новые правила/ограничения); 2) актуализировать этот документ (статусы, «как работает»); 3) отчитаться в `feedback/2026-12-22-percent-float-assignment-not-flagged.md` и `feedback/index.md`; 4) деплой LSP-бинарника | `README.md`, `AGENTS.md`, `feedback/*` | `cargo test`, E2E, деплой | ✅ |

**Порядок и атомарность**: W1 → W2 → W3 → W4 → W5 → W6. Каждая задача — отдельный атом
(код + unit-тесты; E2E частичной работы после каждого блока; ревью `dayz-reviewer` на
нетривиальные изменения; коммит — по запросу). Бюджет итераций на задачу — ≤3.

### 6.1 W5 mini-calibration (K1–K3): KNOWN-GOOD контексты и `=`/init

Проведена перед W5 на том же стенде (4 воркера, 780 кейсов; **178/178 + 10 K1X**
одиночных перепроверок совпали): `w5-contexts-summary.md`, `w5-contexts-validation.md`.
Сырьё: `/tmp/opencode/operators-w5-20261222-061448/`.

| Блок | Кейсов | OK | COMPILE-ERR | Что проверяли |
|---|---:|---:|---:|---|
| K1 | 685 | 408 | 277 | KNOWN-GOOD пары операторов во всех 5 контекстах |
| K2 | 91 | 39 | 52 | простое `=`/инициализация: init vs assign-uninit vs assign-init × 25 пар |
| K3 | 4 | 0 | 4 | чтение `v[0]` в 5 контекстах |

| Находка K1–K3 | Правило компилятора |
|---|---|
| `vector ± vector` | OK `IBV` (I→0, B→false, V→сумма/разность); `F`/`S` → ERR |
| `vector * vector` | OK `IFBV` (V — векторное произведение, F→`32`); `S` → ERR |
| `vector * float` / `float * vector` | OK `IBV`; `F`/`S` → ERR |
| `vector * int` / `int * vector` | **переменная `ib` — ERR во всех контекстах**; **литерал `7 * va` / `va * 7`** — OK `IBV`, `F/S` ERR (ваниль использовала литералы) |
| `string + {string,int,float,bool,vector}` | OK только `VS` (S — конкатенация, V → `Z`); `I/F/B` → ERR |
| `int & | ^ << >> int` | OK `IBV`; `F` → `Unknown operator`; `S` → `Incompatible` |
| `&&`/`||`, сравнения, унарный `!` | OK `IFB`; `V/S` → `Can't condition to non numeric type` |
| `vector ± "7 8 9"` (veclit) | только `V`-контекст; остальные → ERR |
| `~int` | OK только `IB`; `F/V/S` → `'~' : illegal on operands of type '<ctx>'` |
| `-int/-float` | OK `IFB`; `V/S` → ERR; `-vector` — только `V` |
| `v[0]` (чтение) | OK **только `F`** (`Incompatible parameter` в `I/B/V/S`) |
| `=`/init/assign (K2) | все три режима **идентичны**; `vector ← только vector`, `string ← только string`; `int/float/bool` взаимозаменяемы; литералы: `int = 2.5` → 2, `float = true` → 1, `bool = 2.5/7` → true, `vector = 7/true` — ERR |

### 6.2 Что сделано и как работает (W1–W6) — ✅ выполнено

| Задача | Реализация | Тесты / E2E |
|---|---|---|
| **W1** `%` | `src/semantic.rs`: разбор `Binary(%)` в `binary_operand_info`/`binary_operand_error_message` (валидны только `int`/`bool`-операнды; float-операнд → `Unknown operator '%': '%' does not support float operands; use Math.ModFloat(x, y)`; vector/string → `... only supported for int/bool operands`); контекстное правило `expression_context_outcome`: валидный `%` в `float`-контексте → `Unknown operator '%': engine compiler rejects '%' in float context. Use Math.ModFloat(x, y)`, в `vector`-контексте → `Ok` (`Z`); `%=` — parse error (тест `test_percent_assign_is_parse_error`); контексты: поле/локал/assign/`return`/аргумент | `test_percent_*` (14 тестов); E2E: pre-fix `HearthsideIndoorHeating.c:396` (server) → ERROR L396 с `Math.ModFloat`; текущий файл → 0 |
| **W2** `vector[i]` | `expr_type_ref(Index)`: `TypeRef::Array`/`Template(array/set/map)` → элемент, скалярный `vector` → `float`; `is_vector_expr` — только скалярный `vector`; `analyze_expression(Index)`: константный индекс `<0`/`>=3` → `Subscript out of range`; compound на `Index(vector)` → `Operator '<op>' not supported with array accessor [] (TODO)`; `v[i]++/--` (prefix/postfix) → `Operator '++/--' is not supported on temporary values (TODO)`; `v[0] = string` → несовместимый тип; динамический индекс не флагуется | `test_vector_*` (10 тестов); фикстуры E2E |
| **W3** compound/ICE | `compound_assignment_error` только для простых lvalue (`Identifier`/`MemberAccess`; `vector`-Index обрабатывает W2; `array/map`-Index не калибровался — молчим): `float` LHS с `&= |= ^= <<= >>=` и `vector`/`string` LHS с `*= /= &= |= ^= <<= >>=` (same-type RHS) → `Engine Internal compiler error ... (enf_scriptcompiler.cpp:11363)`; несовместимые RHS → `Incompatible type in compound assignment`; `int`/`bool` LHS bitwise-compound с float/bool RHS — OK; `vector +=/-= vector`, `string += string` — OK | `test_compound_assignment_*` (9 тестов) |
| **W4** унарные | `-string` → `Bad type`; `~`: `expr_type_ref` → `int` для известных примитивов; контекст `float/vector/string` → `'~' : illegal on operands of type '<ctx>'` (включая `~int` — уточнено K1), `int/bool` — OK; `+x` и `%=` — parse error (парсер не принимает); `++/--` string/vector — через `types_compatible` (только свой контекст) | `test_unary_*`, `test_tilde_*`, `test_increment_decrement_string_vector_contexts` |
| **W5** type-checker | `is_numeric_type` включает `bool`; `rule_type_name` (Array → `"array"`, не разворачивается в `vector`); `binary_operand_info` + `expression_context_outcome` + `context_allows_generic` в 5 точках контекста. Операнды: `& | ^ << >>` только int/bool; сравнения — `{int,float,bool}`/vector-vector/string-string; `+ - * /` по матрицам (включая `vector * intLiteral` vs int-переменную, `vector ± VectorLiteral` только V, `string + X`); `&&/||` любые типы. Контексты: numeric/bool-арифметика → `IFBV`; `string+X` → `VS`; `vector ± vector` → `IBV` (с `VectorLiteral` — только V); `vector * vector` → `IFBV`; `vector * float/intLiteral` → `IBV`; bitwise → `IBV` (`F` → `Unknown operator`); булевый результат (`сравнения`/`&&`/`||`/`!`) → `IFB` (`V/S` → `Can't condition to non numeric type`); `v[0]` — только `float`-контекст; `= / init` — по K2 без изменений | `test_w5_*` (14 тестов) + K1–K3 mini-calibration |
| **Parser** (найдено E2E) | `consume_array_brackets` оборачивает объявление с `[N]`/`[]` в `TypeRef::Array` (раньше суффикс выбрасывался) — `vector transform[4]`/`vector mat[3]` больше не считаются скалярным `vector`; `array<vector>` индексация возвращает `vector` | `test_c_array_of_vectors_is_not_scalar_vector`, `test_array_template_and_float_array_indexing`, `test_scalar_vector_component_rules_still_apply`; E2E: 8 false positive (`ColdZero/PlayerBase.c:65-67`, `Bunker.c:106`, `CarScript.c:148`, `BastionPrisoner.c:311`, `OneShot/CarScript.c:95`, `OSD_ActionDigOutStash.c:60`) исчезли |
| **Ревью** | `dayz-reviewer`: 0 критичных / 5 важных / 8 косметических → важные исправлены в rework: раздельные тексты `%` для float-операнда/контекста, единый разбор операндов, быстрый путь/без лишних аллокаций в контексте, compound только для простых lvalue, строгий `analyze_errors` (parse-ошибки), дубли предикатов/комментарии | 360 unit-тестов passed, 0 failed, 1 ignored |
| **W6** документация | `README.md`, `AGENTS.md`, этот отчёт, `feedback/2026-12-22-*`, `feedback/index.md`, `docs/research/operator-usage.md` (уточнения); деплой `/opt/enf-lsp/enforce-script-lsp` sha256 `183f6d2789e4a3b3ea6c94d51fccaff460f53bae4ecb50ffd90cf04dbc026f9e` | — |

**E2E old-vs-new (`dayz-devaliada`, все 383 `.c`)**: client 63→63, server 65→65
diagnostics (added 0 / removed 0) после фикса `vector arr[N]`; фикстуры `W5Fixture.c` +
`W5VecArray.c` — скалярные правила срабатывают, C-массивы векторов чистые.

## 7. Находка → поведение LSP до правок → требуемое → задача (все выполнены в W1–W5)

| Находка | Сейчас в LSP (`src/semantic.rs`) | Требуется | Задача |
|---|---|---|---|
| `float phase = botId % 60;` | `expr_type_ref(%)` → `int`; `types_compatible(float,int)` → true → 0 ошибок | ERROR `Unknown operator '%'` + подсказка `Math.ModFloat` | W1 |
| `ia % fb` (float-операнд) | `expr_type_ref` → `float`; ошибки нет | ERROR `Unknown operator '%'` | W1 |
| `%=` | парсер не знает оператор (`Percent` + `=`) → скорее parse error; проверить | закрепить тестом | W1 |
| `v[0] += 1` | `Index` на vector не типизируется; compound не проверяется → 0 ошибок | ERROR `Operator '+=' not supported with array accessor []` | W2 |
| `v[0]++`, `v[0]--` | постфиксный Unary не проверяется | ERROR `Operator '++' not supported on temporary values` | W2 |
| `v[3]` | `expr_type_ref(Index)` на vector → None | ERROR `Subscript out of range` (константный индекс) | W2 |
| `v[0] = "1 2 3"` | `Index(vector)` → None → нет ошибки | ERROR (несовместимый тип float vs string) | W2 |
| `float f; f &= 1;` / `vector v; v *= v;` | compound не проверяется | ERROR (ICE 11363) | W3 |
| `va += ib` / `sa += ib` | нет проверки | ERROR (несовместимый RHS) | W3 |
| `int x = 1; x &= 2.5;` | нет проверки | OK (калибровка: компилируется) | W3 |
| `+x` | парсер не принимает унарный `+` → ошибка парсера | закрепить тестом | W4 |
| `-sa` (string) | `expr_type_ref(Unary)` → string; `types_compatible` с int? зависит от контекста | ERROR `Bad type` для `-string` | W4 |
| `~fa` в `float`-контексте | `expr_type_ref(Unary)` → float; ошибки нет | ERROR `'~' : illegal on operands of type 'float'` | W4 |
| `int && string` | `expr_type_ref(&&)` → bool; операнды не проверяются | OK в ctx int/float/bool (truthiness) | W5 |
| `bool b = vector && bool;` / `string s = a == b;` | `expr_type_ref(==)` → bool; `types_compatible(string,bool)` → false (ERROR) | ERROR `Can't condition to non numeric type` (текст уточнить) | W5 |
| `vector res; res = ia % ib;` | `types_compatible(vector,int)` → false → ложный ERROR (если `res` типизирован как vector) | уточнить по W5.1 (компилятор ведёт себя по-разному для init/uninit vector) | W5.1 |
| `bool b = fb;` | `types_compatible(bool,float)` → true (numeric) → OK | OK (калибровка подтверждает) | W5 |
| `vector va;` сравнения `va < vb` | `expr_type_ref(<)` → bool; операнды не проверяются | OK в ctx IFB; `vector < int` — ERR | W5 |
| `string` в числовом контексте | `types_compatible(string,int)` → false → ERROR | ERROR (совпадает) | — |
| `int & float` | `expr_type_ref(&)` → int; ошибки нет | ERROR `Unknown operator '&'` | W5 |

## 8. Артефакты

- `docs/research/operator-usage.md` — греп ванильных/Expansion/dayz-devaliada скриптов:
  KNOWN-GOOD пары и TEST-список.
- `docs/research/operator-matrix-2026-12-22/summary.md` — полные матрицы, все 442 OK-значения,
  все уникальные ошибки.
- `docs/research/operator-matrix-2026-12-22/validation_summary.md` — валидация одиночными
  прогонами (244 кейса).
- `docs/research/operator-matrix-2026-12-22/w5-contexts-summary.md` /
  `w5-contexts-validation.md` — мини-калибровка W5 (K1–K3: KNOWN-GOOD контексты, `=`/init,
  `v[0]`; 780 кейсов + 188 одиночных проверок).
- Сырые результаты и скрипты стенда (на момент отчёта):
  `/tmp/opencode/operators-matrix-20261222-051715/` (125 МБ),
  `/tmp/opencode/operators-matrix-validation-20261222-053349/` (124 МБ).
