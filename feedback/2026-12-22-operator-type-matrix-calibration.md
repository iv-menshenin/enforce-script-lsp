# Калибровка операторов Enforce Script: матрица «оператор × типы × контекст»

- **Дата**: 2026-12-22
- **Источник**: продолжение `2026-12-22-percent-float-assignment-not-flagged.md`
  (разбор краша `Unknown operator '%'`); калибровка на изолированном DayZServer
- **Движок**: DayZServer 1.30.164484.93 (Linux)
- **Статус**: калибровка завершена; фиксы в LSP ещё не внесены

## Методика

- **Изоляция**: отдельные экземпляры `DayZServer` на портах `2033–2036`, `instanceId`
  `77–80`, `shardId` `pcts00..03`, temp-профили/конфиги в
  `/tmp/opencode/operators-matrix-20261222-051715/`, временный PBO-мод
  `@PercentSweepTmp0..3` (свой на воркер), `verifySignatures=0`, `ulimit -c 0`.
  Рабочий сервер пользователя (порт 2302) и клиент не затрагивались; после прогона
  процессы убиты по PID, симлинки/storage/`error_*.log` убраны.
- **Тестовый мод**: `4_World/PercentSweep.c` (класс `PercentSweepCase.Run()`) +
  `5_Mission/PercentSweepMission.c` (`modded class MissionServer { override void OnInit() { ... } }`),
  печать результата через `Print("result: " + res)` (работает для всех 5 типов:
  `int` → `7`, `float` → `7.5`, `bool` → `true`, `string` → `abc`,
  `vector` → `<1.000000, 2.000000, 3.000000>`).
- **Сетка**: типы `int`, `float`, `bool`, `vector`, `string`; контексты-получатели — те же 5
  (`T res; res = <expr>;`). Блоки:
  - **A** — `%`: полная сетка 5×5×5 (125);
  - **B** — остальные 17 бинарных (`+ - * / & | ^ << >> == != < <= > >= && ||`):
    пары, не отмеченные как KNOWN-GOOD в `docs/research/operator-usage.md`, × 5 контекстов (1730);
  - **C** — унарные `- + ! ~`, `++/--` (prefix/postfix) × 5 типов × 5 контекстов (120);
  - **D** — `op=` (`+= -= *= /= %= &= |= ^= <<= >>=`) × 5×5 + простое `=` (250);
  - **E** — `vector[i]`: compound/инкременты на компоненте, `=`, чтение, OOB (37).
- **Всего**: 2262 кейса; исполнение батчами по 30 кейсов на запуск, затем **валидация
  одиночными прогонами** (1 кейс = 1 PBO = 1 сервер): 244 кейса (198 COMPILE-ERR + 46 OK) —
  **198/198 COMPILE-ERR совпали** (kind + точный текст ошибки + строка исходника), 44/46 OK
  совпали; 2 расхождения — только недетерминированное значение `~vector`/`~string` (UB,
  меняется от запуска к запуску). Классификация OK/ERR надёжна.
- **Счётчики**: OK **442**, COMPILE-ERR **1820**, RUNTIME-ERR 0, TIMEOUT 0.

Полные таблицы: `docs/research/operator-matrix-2026-12-22/summary.md` (матрицы 5×5 по
каждому оператору, все OK-значения, все уникальные ошибки) и `validation_summary.md`.
Сырые данные (2262 строки): `/tmp/opencode/operators-matrix-20261222-051715/results/results.tsv`.

## A. Оператор `%`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | OK (`7%3=1`) | ERR `Unknown operator '%'` | OK (`7%false=0`) | ERR | ERR |
| **float** | ERR | ERR | ERR | ERR | ERR |
| **bool** | OK (`true%3=1`) | ERR | OK (`true%false=0`) | ERR | ERR |
| **vector** | ERR | ERR | ERR | ERR | ERR |
| **string** | ERR | ERR | ERR | ERR | ERR |

- Валидны только `int`/`bool`-операнды (`bool` = 0/1); **любой `float`-операнд →
  `Unknown operator '%'`**.
- **Важно (исходный фидбэк)**: при **любом валидном `%` в `float`-контексте**
  (`float res; res = ia % ib;`) компилятор даёт `Unknown operator '%'`.
  Контексты: `int` OK (int), `bool` OK (truthiness), `vector` OK — но значение **нулевой
  вектор** `Z` (неявная конверсия int→vector), `string` ERR (`Incompatible parameter`).
- `int % false` / `false % ...` → `0` (деление на 0 в `%` молча даёт 0, не проверять).
- `%=` — `Syntax error` ВСЕГДА (во всех 5×5 комбинациях, включая `ia %= ib` и `v[0] %= 1`):
  оператор `%=` парсером Enforce не поддерживается.

## B. Остальные бинарные операторы — семантика и неожиданности

Матрицы 5×5 по каждому оператору — в `docs/research/operator-matrix-2026-12-22/summary.md`.
Ключевые результаты (в ячейке — контексты, где компилируется: I=int, F=float, B=bool,
V=vector, S=string):

- **Арифметика с `bool`**: `bool + - * / int|float|bool` компилируется (bool=0/1),
  результат — числовой (IFBV). Это шире, чем следует из ванильного кода.
- **`&&` / `||`**: компилируются для **любых** пар типов (int/float/bool/vector/string —
  truthiness: vector и непустая string истинны) в контекстах `int/float/bool` (IFB).
  В контекстах `vector`/`string` → `Can't condition to non numeric type` (ошибка контекста,
  не оператора).
- **Сравнения** (`== != < <= > >=`): не-KNOWN-GOOD пары (`int == bool`, `bool < int`,
  `vector < vector` и т.п.) компилируются в контекстах IFB; результат — bool. Сравнения
  `vector` со скаляром — ERR. `vector < vector`/`> vector` дают bool по непрозрачной
  семантике (`<1,2,3> > <4,5,6>` → true).
- **Битовые и сдвиги** (`& | ^ << >>`): только операнды `int`/`bool` (float-операнд →
  `Unknown operator '&'` и т.п.); результат компилируется в контекстах I/B/V, но **не F**
  (float-контекст → ошибка). `int & bool`, `bool & int`, `bool & bool` — OK.
- **`vector`-арифметика**: `vector ± vector`, `vector * float/int`, `float/int * vector`,
  `vector * vector` — KNOWN-GOOD (в ванили). **`vector ± scalar` ERR**, **`vector / *` ERR**
  (`Unknown operator '/'`), **`vector % ...` ERR**. `vector = scalar` — ERR.
- **Строки**: `string + string/int/float/bool/vector` — KNOWN-GOOD (конкатенация);
  `string - * / %`, битовые, сдвиги → ошибки (`Unknown operator`/`Incompatible parameter`);
  логические `string && ...` — компилируются в IFB (truthiness); `string` в контекстах
  булевого результата — `Can't condition to non numeric type`.
- **Контекстные конверсии**:
  - `int`/`float`/`bool`-результат в **`vector`** → компилируется и даёт **нулевой вектор**
    `Z` (неявная int/float/bool→vector!);
  - булев результат (сравнения, `&&/||`) в `vector`/`string` → `Can't condition to non
    numeric type`;
  - числовой результат в `string` → `Incompatible parameter '<rhs>'`;
  - деление на `false` (`float / false`) — UB, значения зависят от контекста
    (`float`→0, `int`→10) — не опираться.

## C. Унарные и `++/--`

- **Унарный `+x` — `Syntax error` для всех 5 типов** (в Enforce его нет).
- `-bool` компилируется (`-true = -1`); `-string` → `Bad type 'sa'`; `-int/float/vector` —
  KNOWN-GOOD.
- `!` — KNOWN-GOOD для всех 5 типов.
- `~`: KNOWN-GOOD только `~int`. `~float/bool/vector/string` **компилируется** в контекстах
  `int`/`bool`, но результат — UB/мусор (`~7.5` → `-1089470465`, `~bool` → `-2`,
  `~vector`/`~string` — недетерминированные значения, меняются между запусками); в
  контекстах `float`/`vector`/`string` → `'~' : illegal on operands of type '<ctx>'`.
- `++/--`: prefix `++float/--float/++bool/--bool` OK; `string`/`vector` — компилируются
  только в своём контексте с мусорной семантикой (`++string` `"abc"`→`"bc"`,
  `--string`→`""`, `++vector`→`Z`, `--vector`→`<-0.000000, 0.000000, 2.000015>`), в прочих
  контекстах — ошибка. Постфиксные `string++/--` и `vector++/--` — те же странности /
  `Can't find variable`.

## D. Присваивания `op=` и простое `=`

- **`%=` — `Syntax error` всегда**.
- **`float` LHS с `&= |= ^= <<= >>=`** (int/float/bool RHS) → **`Internal compiler error
  ... enf_scriptcompiler.cpp : 11363`**; **`vector`/`string` LHS** с same-type RHS для
  `*= /= &= |= ^= <<= >>=` — тоже **ICE 11363**. (Исключения: `vector +=/-= vector`,
  `string += string`, `int/float += ...` — валидны.)
- `int`/`bool` LHS: `+= -= *= /=` с `int/float/bool` RHS OK (в т.ч. `int *= float`,
  `bool += int`); `int` LHS bitwise compound принимает float/bool RHS (`ia &= fb` с 2.5 → 2,
  `ia <<= ib` → 56); с `vector/string` RHS — ERR.
- `vector`/`string` LHS: только `vector +=/-= vector`, `string += string`; остальные RHS →
  `Incompatible parameter '@v00'/'@s00'`; `vector/string` same-type прочие compound → ICE.
- Простое `=`: после KNOWN-GOOD и same-type единственная дополнительная валидная —
  **`bool = float`** (`2.5` → `true`). `vector = scalar/string`, `int/float = vector/string`,
  `string = не-string` → ERR.

## E. `vector[i]`

- Любое **составное присваивание компоненте** `v[0] += -= *= /= &= |= ^= <<= >>= 1/1.5`
  → `Operator '<op>' not supported with array accessor [] (TODO)`; `v[0] %= ...` →
  `Syntax error`.
- `v[0]++`, `v[0]--` → `Operator '++'/'--' is not supported on temporary values (TODO)`;
  `v[2]++` → странно `Index out of range (1 >= 2) 'v'`.
- `v[0] = int/float` OK; **`v[0] = true` OK (→ `1`)**; `v[0] = "1 2 3"` →
  `Incompatible parameter 'v'`.
- `v[3]` константой → `Subscript out of range on variable v`; `v[i]` с динамическим `int i = 3`
  **компилируется и молча возвращает `0`** (без ошибки/варнинга).
- Контроль: `x = v[0]; x += 1; v[0] = x;` → OK (`v[0]=2`); чтение `v[0] + v[1]` → `3`,
  `v[0] < v[1]` → `true`, `v[0] == v[1]` → `false`, `v[0] % v[1]` → `Unknown operator '%'`
  (float-операнды).

## Что из этого следует для LSP

1. **Закрыть `percent-float-assignment-not-flagged`**: `%` с float-операндом или в
   float-контексте — ERROR (`Unknown operator '%'`), подсказка `Math.ModFloat(x, y)`;
   `%` в `int`/`bool`-контексте валиден; `%=` — syntax error (парсер LSP его и так не
   поддерживает — проверить сообщение).
2. **`vector[i]`**: `v[i] op= ...` и `v[i]++/--` — ERROR (движок не поддерживает);
   константный `v[3]` — ERROR; динамический OOB не ловится (статически).
3. **Compound ICE**: `float` LHS с bitwise compound и `vector`/`string` LHS с
   `*= /= &= |= ^= <<= >>=` — ERROR (движковый ICE), не молчать.
4. **Унарный `+x`** — ERROR `Syntax error` для всех типов (проверить, принимает ли его
   парсер LSP).
5. **Ложные ошибки/расхождения текущего type-checker** (кандидаты на правку
   `types_compatible`/`expr_type_ref`):
   - `vector`-контекст для числового/булевого результата: компилятор принимает
     (`int/float` → нулевой вектор `Z`, bool → `Can't condition...`); LSP сейчас, вероятно,
     даёт ERROR на `int→vector` — решить, разрешать (как компилятор) или предупреждать о `Z`;
   - `bool = float` — валидно;
   - `&&`/`||` для любых типов в `int/float/bool`-контексте (truthiness) — не ругаться на
     типы операндов; в `vector`/`string`-контексте — ошибка `Can't condition to non numeric type`;
   - сравнения `vector` с `vector` (IFB), `int`/`float`/`bool` между собой — валидны;
     `vector` со скаляром — ERR;
   - битовые/сдвиги: `float`-операнд — ERR; `float`-контекст — ERR; `bool`/`int` — OK;
   - `~` на не-int — компилируется только в `int/bool`-контексте, но UB; в
     `float/vector/string`-контексте — ERR (`illegal on operands`);
   - `string` в числовых/булевых контекстах, `string -= / * / ...` — ERR.

Сырые артефакты калибровки (на момент отчёта): `/tmp/opencode/operators-matrix-20261222-051715/`
(`results/results.tsv`, `results/validation.tsv`, `results/ok_values.tsv`,
`results/compile_errors.tsv`, скрипты `scripts/matrix_*.py`, `make_pbo.py`).


## Что будет выполнено (кратко)

| # | Задача | Статус |
|---|---|---|
| W1 | `%` с float-операндом / в float-контексте → ERROR `Unknown operator '%'` (+`Math.ModFloat`), `%=` — syntax error | ✅ |
| W2 | `vector[i]`: compound/`++/--` → ERROR, `v[3]` const → ERROR, `v[i] = string` → ERROR | ✅ |
| W3 | Compound `op=`: `float` LHS bitwise и `vector`/`string` LHS `*= /= &= |= ^= <<= >>=` → ERROR (ICE 11363); валидные смеси `int`/`bool` — не ругать | ✅ |
| W4 | Унарные: `+x` — syntax error, `-string` — ERROR, `~` в ctx float/vector/string — ERROR | ✅ |
| W5 | Выравнивание type-checker: `&&/||` любые типы в numeric-ctx, сравнения `vector`, битовые/float, `bool = float`, `vector`-контекст (мини-калибровка), string-контексты | ✅ |
| W6 | Документация, E2E, отчёт в фидбэке, деплой | ✅ |

Полные таблицы исследования и план работ: `docs/research/operator-matrix-2026-12-22/README.md`
(+ `summary.md`, `validation_summary.md`).


## Что сделано и как работает (W1–W6, 2026-12-22)

| Задача | Реализация / как работает | Статус |
|---|---|---|
| W1 `%` | `src/semantic.rs`: операнды `int`/`bool` only; float-операнд и float-контекст (5 точек) → `Unknown operator '%'` с `Math.ModFloat(x, y)`; `%` в `vector`-контексте OK (`Z`); `%=` parse error | ✅ |
| W2 `vector[i]` | скалярный `vector`: `v[i]` → `float`, compound/`++/--` → `Operator ... array accessor []`/`temporary values`, const `v[3]` → `Subscript out of range`, `v[0] = string` → ошибка; `TypeRef::Array`/`array<T>` обрабатываются до скалярного vector; `parser.rs`: `[N]` после имени → `TypeRef::Array` | ✅ |
| W3 compound/ICE | `compound_assignment_error` (простые lvalue `Identifier`/`MemberAccess`): `float` LHS bitwise и `vector`/`string` LHS `*= /= &= |= ^= <<= >>=` → `Engine Internal compiler error ... 11363`; несовместимые RHS → `Incompatible type in compound assignment`; валидные `int`/`bool` смеси — OK | ✅ |
| W4 унарные | `-string` → `Bad type`; `~` любой примитив в `float/vector/string` → `'~' : illegal on operands of type '<ctx>'` (в `int/bool` OK); `+x`/`%=` — parse error | ✅ |
| W5 type-checker | `bool` как numeric; `binary_operand_info`/`expression_context_outcome`/`context_allows_generic`: матрица операндов и контекстов по калибровке (bitwise, сравнения, `&&/||`, `+ - * /` с `vector*intLiteral`, `VectorLiteral`, `string+X`, `v[0]` только `float`-контекст, `~`, `Can't condition...`); W5 mini-calibration K1–K3 (780 кейсов, 188 одиночных проверок) — `w5-contexts-summary.md` | ✅ |
| W6 | `README.md`, `AGENTS.md`, `docs/research/operator-usage.md`, отчёты в `feedback/`, `feedback/index.md`, деплой `/opt/enf-lsp/enforce-script-lsp` sha256 `183f6d2789e4a3b3ea6c94d51fccaff460f53bae4ecb50ffd90cf04dbc026f9e` | ✅ |

Проверка: **360 unit-тестов passed, 0 failed, 1 ignored**; E2E old-vs-new по всем 383 `.c`
`dayz-devaliada` — 0 новых diagnostics (client 63→63, server 65→65); pre-fix
`HearthsideIndoorHeating.c:396` ловится (`Unknown operator '%'` + `Math.ModFloat`);
фикстуры `vector arr[N]`/`W5Fixture.c` соответствуют калибровке.
