# W5 mini-calibration — итоговая сводка

Корень: `/tmp/opencode/operators-w5-20261222-061448`

Движок: DayZServer 1.30.164484.93. 4 воркера, батчи по 30 (методика провалидирована ранее: 198/198 одиночных COMPILE-ERR совпали), затем одиночная перепроверка K2/K3/целевых K1 и literal int×vector (см. `validation_summary.md`).

## Счётчики

| Всего | OK | COMPILE-ERR | RUNTIME-ERR | TIMEOUT |
|---|---|---|---|---|
| 780 | 447 | 333 | 0 | 0 |

| Блок | Кейсов | OK | COMPILE-ERR |
|---|---|---|---|
| K1 | 685 | 408 | 277 |
| K2 | 91 | 39 | 52 |
| K3 | 4 | 0 | 4 |

Wall-time воркеров (4 параллельно): w0 09:23:16→09:27:09; w1 09:23:16→09:27:26; w2 09:23:16→09:27:46; w3 09:23:16→09:27:28.

## K1 — KNOWN-GOOD пары во всех 5 контекстах

Матрицы 5×5 (`lhs` строки × `rhs` столбцы) по каждому оператору; в ячейке — буквы контекстов, где OK: `I`=int, `F`=float, `B`=bool, `V`=vector, `S`=string; `ERR` = все 5 контекстов COMPILE-ERR; `-` = пара не входила в K1. Полные значения — `results/k1_values.tsv`.

### K1: `+`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IFBV | IFBV | - | - | - |
| **float** | IFBV | IFBV | - | - | - |
| **bool** | - | - | - | - | - |
| **vector** | - | - | - | IBV | - |
| **string** | VS | VS | VS | VS | VS |

### K1: `-`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IFBV | IFBV | - | - | - |
| **float** | IFBV | IFBV | - | - | - |
| **bool** | - | - | - | - | - |
| **vector** | - | - | - | IBV | - |
| **string** | - | - | - | - | - |

### K1: `*`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IFBV | IFBV | - | ERR | - |
| **float** | IFBV | IFBV | - | IBV | - |
| **bool** | - | - | - | - | - |
| **vector** | ERR | IBV | - | IFBV | - |
| **string** | - | - | - | - | - |

### K1: `/`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IFBV | IFBV | - | - | - |
| **float** | IFBV | IFBV | - | - | - |
| **bool** | - | - | - | - | - |
| **vector** | - | - | - | - | - |
| **string** | - | - | - | - | - |

### K1: `&`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IBV | - | - | - | - |
| **float** | - | - | - | - | - |
| **bool** | - | - | - | - | - |
| **vector** | - | - | - | - | - |
| **string** | - | - | - | - | - |

### K1: `|`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IBV | - | - | - | - |
| **float** | - | - | - | - | - |
| **bool** | - | - | - | - | - |
| **vector** | - | - | - | - | - |
| **string** | - | - | - | - | - |

### K1: `^`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IBV | - | - | - | - |
| **float** | - | - | - | - | - |
| **bool** | - | - | - | - | - |
| **vector** | - | - | - | - | - |
| **string** | - | - | - | - | - |

### K1: `<<`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IBV | - | - | - | - |
| **float** | - | - | - | - | - |
| **bool** | - | - | - | - | - |
| **vector** | - | - | - | - | - |
| **string** | - | - | - | - | - |

### K1: `>>`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IBV | - | - | - | - |
| **float** | - | - | - | - | - |
| **bool** | - | - | - | - | - |
| **vector** | - | - | - | - | - |
| **string** | - | - | - | - | - |

### K1: `&&`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | IFB | - | - |
| **float** | - | - | IFB | - | - |
| **bool** | IFB | IFB | IFB | - | IFB |
| **vector** | - | - | - | - | - |
| **string** | - | - | IFB | - | - |

### K1: `||`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | - | - | IFB | - | - |
| **float** | - | - | IFB | - | - |
| **bool** | IFB | IFB | IFB | - | IFB |
| **vector** | - | - | - | - | - |
| **string** | - | - | IFB | - | - |

### K1: `==`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IFB | IFB | IFB | - | - |
| **float** | IFB | IFB | IFB | - | - |
| **bool** | IFB | IFB | IFB | - | - |
| **vector** | - | - | - | IFB | - |
| **string** | - | - | - | - | IFB |

### K1: `!=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IFB | IFB | IFB | - | - |
| **float** | IFB | IFB | IFB | - | - |
| **bool** | IFB | IFB | IFB | - | - |
| **vector** | - | - | - | IFB | - |
| **string** | - | - | - | - | IFB |

### K1: `<`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IFB | IFB | IFB | - | - |
| **float** | IFB | IFB | IFB | - | - |
| **bool** | IFB | IFB | IFB | - | - |
| **vector** | - | - | - | IFB | - |
| **string** | - | - | - | - | IFB |

### K1: `<=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IFB | IFB | IFB | - | - |
| **float** | IFB | IFB | IFB | - | - |
| **bool** | IFB | IFB | IFB | - | - |
| **vector** | - | - | - | IFB | - |
| **string** | - | - | - | - | IFB |

### K1: `>`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IFB | IFB | IFB | - | - |
| **float** | IFB | IFB | IFB | - | - |
| **bool** | IFB | IFB | IFB | - | - |
| **vector** | - | - | - | IFB | - |
| **string** | - | - | - | - | IFB |

### K1: `>=`

| lhs\rhs | int | float | bool | vector | string |
|---|---|---|---|---|---|
| **int** | IFB | IFB | IFB | - | - |
| **float** | IFB | IFB | IFB | - | - |
| **bool** | IFB | IFB | IFB | - | - |
| **vector** | - | - | - | IFB | - |
| **string** | - | - | - | - | IFB |

### K1: veclit `vector ± "7 8 9"`

| case | int | float | bool | vector | string |
|---|---|---|---|---|---|
| `va + "7 8 9"` | ERR | ERR | ERR | OK:<8.000000, 10.000000, 12.000000> | ERR |
| `va - "7 8 9"` | ERR | ERR | ERR | OK:<-6.000000, -6.000000, -6.000000> | ERR |

### K1: unary `!`, `-`, `~`

| case | int | float | bool | vector | string |
|---|---|---|---|---|---|
| `!bool` (!ba) | OK:0 | OK:0 | OK:false | ERR | ERR |
| `!float` (!fa) | OK:0 | OK:0 | OK:false | ERR | ERR |
| `!int` (!ia) | OK:0 | OK:0 | OK:false | ERR | ERR |
| `!string` (!sa) | OK:0 | OK:0 | OK:false | ERR | ERR |
| `!vector` (!va) | OK:0 | OK:0 | OK:false | ERR | ERR |
| `-float` (-fa) | OK:-7 | OK:-7.5 | OK:true | ERR | ERR |
| `-int` (-ia) | OK:-7 | OK:-7 | OK:true | ERR | ERR |
| `-vector` (-va) | ERR | ERR | ERR | OK:<-1.000000, -2.000000, -3.000000> | ERR |
| `~int` (~ia) | OK:-8 | ERR | OK:true | ERR | ERR |

### K1: `++/--` prefix/postfix

| case | int | float | bool | vector | string |
|---|---|---|---|---|---|
| `++postfix` bool (`ba++`) | OK:1 | OK:1 | OK:true | ERR | ERR |
| `++postfix` float (`fa++`) | OK:7 | OK:7.5 | OK:true | ERR | ERR |
| `++postfix` int (`ia++`) | OK:7 | OK:7 | OK:true | ERR | ERR |
| `++prefix` bool (`++ba`) | OK:2 | OK:2 | OK:true | ERR | ERR |
| `++prefix` float (`++fa`) | OK:8 | OK:8.5 | OK:true | ERR | ERR |
| `++prefix` int (`++ia`) | OK:8 | OK:8 | OK:true | ERR | ERR |
| `--postfix` bool (`ba--`) | OK:1 | OK:1 | OK:true | ERR | ERR |
| `--postfix` float (`fa--`) | OK:7 | OK:7.5 | OK:true | ERR | ERR |
| `--postfix` int (`ia--`) | OK:7 | OK:7 | OK:true | ERR | ERR |
| `--prefix` bool (`--ba`) | OK:0 | OK:0 | OK:false | ERR | ERR |
| `--prefix` float (`--fa`) | OK:6 | OK:6.5 | OK:true | ERR | ERR |
| `--prefix` int (`--ia`) | OK:6 | OK:6 | OK:true | ERR | ERR |

### K1: `vector[i]` read

| case | int | float | bool | vector | string |
|---|---|---|---|---|---|
| `v[0]` | ERR | OK:1 | ERR | ERR | ERR |

### K1: значения по контекстам для ключевых пар

| op | lhs/rhs | I | F | B | V | S |
|---|---|---|---|---|---|---|
| `+` | int/int | `10` | `10` | `true` | `<0.000000, 0.000000, 0.000000>` | ERR |
| `-` | int/int | `4` | `4` | `true` | `<0.000000, 0.000000, 0.000000>` | ERR |
| `*` | int/int | `21` | `21` | `true` | `<0.000000, 0.000000, 0.000000>` | ERR |
| `/` | int/int | `2` | `2.33333` | `true` | `<0.000000, 0.000000, 0.000000>` | ERR |
| `+` | float/int | `10` | `10.5` | `true` | `<0.000000, 0.000000, 0.000000>` | ERR |
| `*` | int/float | `17` | `17.5` | `true` | `<0.000000, 0.000000, 0.000000>` | ERR |
| `/` | float/int | `2` | `2.5` | `true` | `<0.000000, 0.000000, 0.000000>` | ERR |
| `/` | int/float | `2` | `2.8` | `true` | `<0.000000, 0.000000, 0.000000>` | ERR |
| `&` | int/int | `3` | ERR | `true` | `<0.000000, 0.000000, 0.000000>` | ERR |
| `|` | int/int | `7` | ERR | `true` | `<0.000000, 0.000000, 0.000000>` | ERR |
| `^` | int/int | `4` | ERR | `true` | `<0.000000, 0.000000, 0.000000>` | ERR |
| `<<` | int/int | `56` | ERR | `true` | `<0.000000, 0.000000, 0.000000>` | ERR |
| `>>` | int/int | `0` | ERR | `false` | `<0.000000, 0.000000, 0.000000>` | ERR |
| `+` | vector/vector | `0` | ERR | `false` | `<5.000000, 7.000000, 9.000000>` | ERR |
| `-` | vector/vector | `0` | ERR | `false` | `<-3.000000, -3.000000, -3.000000>` | ERR |
| `*` | vector/vector | `0` | `32` | `false` | `<-3.000000, 6.000000, -3.000000>` | ERR |
| `*` | vector/float | `0` | ERR | `false` | `<2.500000, 5.000000, 7.500000>` | ERR |
| `*` | float/vector | `0` | ERR | `false` | `<30.000000, 37.500000, 45.000000>` | ERR |
| `+` | string/string | ERR | ERR | ERR | `<0.000000, 0.000000, 0.000000>` | `abcdef` |
| `+` | string/int | ERR | ERR | ERR | `<0.000000, 0.000000, 0.000000>` | `abc3` |
| `+` | string/float | ERR | ERR | ERR | `<0.000000, 0.000000, 0.000000>` | `abc2.5` |
| `+` | string/bool | ERR | ERR | ERR | `<0.000000, 0.000000, 0.000000>` | `abcfalse` |
| `+` | string/vector | ERR | ERR | ERR | `<0.000000, 0.000000, 0.000000>` | `abc<4.000000, 5.000000, 6.000000>` |
| `==` | vector/vector | `0` | `0` | `false` | ERR | ERR |
| `!=` | vector/vector | `1` | `1` | `true` | ERR | ERR |
| `<` | vector/vector | `0` | `0` | `false` | ERR | ERR |
| `<=` | vector/vector | `0` | `0` | `false` | ERR | ERR |
| `>` | vector/vector | `1` | `1` | `true` | ERR | ERR |
| `>=` | vector/vector | `1` | `1` | `true` | ERR | ERR |
| `==` | string/string | `0` | `0` | `false` | ERR | ERR |
| `<` | string/string | `1` | `1` | `true` | ERR | ERR |
| `>` | string/string | `0` | `0` | `false` | ERR | ERR |
| `&&` | bool/bool | `0` | `0` | `false` | ERR | ERR |
| `||` | string/bool | `1` | `1` | `true` | ERR | ERR |

### K1: находки/отличия контекстов от известных правил

- Числовые `int/float` `+ - * /`: компилируются в `I/F/B/V`, контекст `S` → `Incompatible parameter '<rhs>'`; **значения зависят от контекста**: `int/int`: `+`→I10/F10, `-`→I4/F4, `*`→I21/F21, `/`→I2/F2.33333; `float/int /`→I2/F2.5; `int/float /`→I2/F2.8; `int*float`→I17/F17.5 (усечение при int-контексте).
- `vector + vector` / `vector - vector`: OK `IBV`; в `int`→`0`, `bool`→`false`, `vector`→сумма/разность; `float` и `string` → ERR (`Incompatible parameter 'vb'`).
- `vector * vector`: OK `IFBV`: в `vector` — **векторное произведение** `va×vb=<-3,6,-3>`; `int`→0, `bool`→false; `float`→**32** (непрозрачная конверсия; проверено одиночно); `string`→ERR.
- `vector * float` / `float * vector`: OK `IBV` (V — покомпонентно: `<2.5,5,7.5>` / `<30,37.5,45>`; I=0, B=false; F и S → ERR `Incompatible parameter 'fb'/'vb'`).
- **`vector * int` и `int * vector` (переменные) — ERR во ВСЕХ контекстах** (`Incompatible parameter 'ib'/'ia'/'vb'`) — отличие от KNOWN-GOOD заметки; см. K1X (литерал `7 * va` / `va * 7`) в `validation_summary.md`.
- `string + {string,int,float,bool,vector}`: OK только `VS`! В `S` — конкатенация (`abcdef`, `abc3`, `abc2.5`, `abcfalse`, `abc<4.0,5.0,6.0>`), в `V` → `Z`; `I/F/B` → ERR (`Incompatible parameter '<rhs>'`).
- `int & | ^ << >> int`: OK `IBV`; `float` → `Unknown operator '<op>'`; `string` → `Incompatible parameter 'ib'`; значения I: 3,7,4,56,0; B=true/false; V=Z.
- Сравнения `== != < <= > >=`: все пары OK только `IFB`; `V`/`S` → `Can't condition to non numeric type`. `vector<vector`: ==false, !=true, <false, <=false, >true, >=true; `string<string`: `abc<def` true, `==` false, `>` false; `int/bool`, `bool/int`, `bool/float`, `float/bool` компилируются как сравнение bool(0/1).
- `&&` / `||`: OK `IFB`; `V/S` → `Can't condition to non numeric type`; truthiness: bool/bool false&&false=false, true||false=true; string/vector — true; `int&&bool` 7&&true → true.
- Унарный `!`: все 5 типов OK `IFB`; `V/S` → `Can't condition to non numeric type`. Значения: `!ia=0`, `!fa=0`, `!ba=0` (true→false), `!va=0`, `!sa=0` (непустой vector/string истинны).
- Унарный `-`: `int/float` OK `IFB` (значения -7/-7, -7.5/-7, bool true), `vector` ctx ERR `Incompatible parameter 'res'`; `-vector` OK **только V** (`<-1,-2,-3>`), остальные контексты ERR `Incompatible parameter 'res'`. Контраст с бинарной арифметикой (там V-контекст давал Z).
- `~int`: OK `IB` (I=-8, B=true); `F`/`V`/`S` → `'~' : illegal on operands of type '<ctx>'`.
- `++/--` int/float/bool: OK `IFB`; `V/S` ERR: prefix → `Incompatible parameter 'res'`, postfix → `Can't find variable '<var>'`. Значения: `++ia` I8/F8/Btrue; `++fa` F8.5/I8/Btrue; `++ba` (true) I2/Btrue; `--ba` I0/Bfalse; postfix `ia++`/`fa++`/`ba++` возвращают старое (7/7.5/true) в I/F/B; `--postfix` bool → true (старое true).
- `v[0]` чтение: OK **только F** (=1); `I/B/V/S` → ERR `Incompatible parameter 'res'`.
- `vector ± "7 8 9"` (veclit): компилируется как вектор **только в V-контексте** (`<8,10,12>` / `<-6,-6,-6>`); остальные контексты ERR `Incompatible parameter '7 8 9'`.

## K2 — init vs assign-uninit vs assign-init (25 пар × 3) + литералы

| LHS \ RHS | init (`T res = u;`) | assign-uninit (`T res; res = u;`) | assign-init (`T res = t_init; res = u;`) |
|---|---|---|---|
| **int** ← int | OK:`7` | OK:`7` | OK:`7` |
| **int** ← float | OK:`7` | OK:`7` | OK:`7` |
| **int** ← bool | OK:`1` | OK:`1` | OK:`1` |
| **int** ← vector | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` |
| **int** ← string | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` |
| **float** ← int | OK:`7` | OK:`7` | OK:`7` |
| **float** ← float | OK:`7.5` | OK:`7.5` | OK:`7.5` |
| **float** ← bool | OK:`1` | OK:`1` | OK:`1` |
| **float** ← vector | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` |
| **float** ← string | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` |
| **bool** ← int | OK:`true` | OK:`true` | OK:`true` |
| **bool** ← float | OK:`true` | OK:`true` | OK:`true` |
| **bool** ← bool | OK:`true` | OK:`true` | OK:`true` |
| **bool** ← vector | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` |
| **bool** ← string | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` |
| **vector** ← int | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` |
| **vector** ← float | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` |
| **vector** ← bool | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` |
| **vector** ← vector | OK:`<1.000000, 2.000000, 3.000000>` | OK:`<1.000000, 2.000000, 3.000000>` | OK:`<1.000000, 2.000000, 3.000000>` |
| **vector** ← string | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` |
| **string** ← int | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` |
| **string** ← float | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` |
| **string** ← bool | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` |
| **string** ← vector | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` | ERR:`Incompatible parameter 'res'` |
| **string** ← string | OK:`abc` | OK:`abc` | OK:`abc` |

### K2: литералы `T res = <literal>;`

| lhs | expr | result | значение/ошибка |
|---|---|---|---|
| int | `int res = 2.5;` | OK | `2` |
| int | `int res = true;` | OK | `1` |
| int | `int res = "abc";` | COMPILE-ERR | ERR `Incompatible parameter 'res'` |
| float | `float res = 7;` | OK | `7` |
| float | `float res = true;` | OK | `1` |
| float | `float res = "abc";` | COMPILE-ERR | ERR `Incompatible parameter 'res'` |
| bool | `bool res = 2.5;` | OK | `true` |
| bool | `bool res = 7;` | OK | `true` |
| bool | `bool res = "abc";` | COMPILE-ERR | ERR `Incompatible parameter 'res'` |
| vector | `vector res = 7;` | COMPILE-ERR | ERR `Incompatible parameter 'res'` |
| vector | `vector res = 7.5;` | COMPILE-ERR | ERR `Incompatible parameter 'res'` |
| vector | `vector res = true;` | COMPILE-ERR | ERR `Incompatible parameter 'res'` |
| vector | `vector res = "abc";` | COMPILE-ERR | ERR `Can't find variable 'abc'` |
| string | `string res = 7;` | COMPILE-ERR | ERR `Incompatible parameter '7'` |
| string | `string res = 2.5;` | COMPILE-ERR | ERR `Incompatible parameter '2.5'` |
| string | `string res = true;` | COMPILE-ERR | ERR `Incompatible parameter 'res'` |

### K2: сводка

- **Все три режима (`init`/`assign-uninit`/`assign-init`) дают идентичный результат для всех 25 пар: ДА** — инициализация vs последующее присваивание роли не играют.
- Валидные пары (одинаково для всех 3 режимов):
  - `int` ← `int` (7), `float` (7), `bool` (true→1); невалидно ← `vector`/`string` (`Incompatible parameter 'res'`).
  - `float` ← `int` (7), `float` (7.5), `bool` (true→1); невалидно ← `vector`/`string`.
  - `bool` ← `int` (true), `float` (true), `bool` (true); невалидно ← `vector`/`string`.
  - `vector` ← только `vector` (значение `va`); `int/float/bool/string` → ERR `Incompatible parameter 'res'`.
  - `string` ← только `string`; `int/float/bool/vector` → ERR `Incompatible parameter 'res'`.
- Это объясняет разницу A/B vs D: **прямое присваивание переменной** `vector res; res = ia;` и `va = ib;` — ошибка (`Incompatible parameter '<lhs_var>'`), а **бинарное выражение** в vector-контексте (`res = ia % ib;`, `res = ia + ib;`, `res = sa + sb;`) компилируется и даёт `Z`. То есть неявная int/float→vector конверсия включается только для результата бинарного оператора (и для `%`, `+`, bitwise и т.п.), но не для переменной/унарного/`v[0]`/init/assign.
- Литералы: `int res = 2.5`→2 (усечение), `int res = true`→1; `float res = 7`→7, `float res = true`→1; `bool res = 2.5`→true, `bool res = 7`→true; `vector res = 7/7.5/true` → ERR `Incompatible parameter 'res'`, `vector res = "abc"` → `Can't find variable 'abc'`; `string res = 7/2.5` → ERR `Incompatible parameter '7'/'2.5'`, `string res = true` → ERR `Incompatible parameter 'res'`.

## K3 — `v[0]` в контекстах vector/int/bool/string

| id | ctx | result | значение/ошибка |
|---|---|---|---|
| K3_0001 | vector | COMPILE-ERR | ERR `Incompatible parameter 'res'` |
| K3_0002 | int | COMPILE-ERR | ERR `Incompatible parameter 'res'` |
| K3_0003 | bool | COMPILE-ERR | ERR `Incompatible parameter 'res'` |
| K3_0004 | string | COMPILE-ERR | ERR `Incompatible parameter 'res'` |

- Все 4 контекста (`vector/int/bool/string`) для `res = v[0];` — **COMPILE-ERR `Incompatible parameter 'res'`**; K1 `v[0]` дополнительно подтверждает, что OK только `float` (=1).

## Валидация одиночными прогонами

- Одиночно проверено (с батчевым сравнением): **178**; совпало **178**, расхождений **0**; плюс K1X single-only 10 кейсов.
- Покрытие: **все 91 K2**, все 4 K3, 83 целевых K1 (известные KNOWN-GOOD отличия/редкие контексты), 10 K1X (литерал `7 * va` / `va * 7`).
- **Все одиночные прогоны совпали с батчевыми (kind + value/error/строка исходника).**
- Подробности: `results/validation_summary.md`, `results/validation.tsv`.

