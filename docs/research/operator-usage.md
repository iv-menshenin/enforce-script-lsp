# Использование операторов Enforce Script в ванильных скриптах DayZ

Цель: собрать эмпирическую базу для калибровки компилятора/линтера LSP — какие комбинации
`оператор × типL × типR` заведомо встречаются в компилируемом ванильном коде (кандидаты в
exclusion list), а какие комбинации отсутствуют/редки и требуют проверки на тест-сервере.

Источники:
- `/home/devalio/dayz/Work/DayZ Projects/scripts` (`1_core`, `2_gamelib`, `3_game`, `4_world`,
  `5_mission`, `editor`; ~2800 `.c`-файлов, ~12 МБ).
- Дополнительно (только для редких составных присваиваний): `Work/DayZ-Expansion-Scripts`,
  `Work/dayz-devaliada/src`.

## Метод

1. Собственный токенизатор/анализатор на Python (heredoc, без изменения исходников):
   - вырезаются `//`, `/* */`, preprocessor-строки; строковые литералы сохраняются как токены;
   - отслеживаются области видимости по `{}`, объявления `int/float/bool/vector/string/auto`
     (включая поля, локальные, параметры, `auto` по простому RHS), массивы `T name[N]`;
   - бинарные операции типизируются по операндам с учётом приоритетов (`+`/`-`/`*`/`%`/сравнения/
     `&&`/`||`/битовые), унарные — отдельно; присваивания — по типу LHS и RHS;
   - string-литералы вида `"0 0 0"` (`veclit`) отделены от обычных строк;
   - `vector mat[4]` (массив векторов) отличается от скалярного `vector v` (`v[i]` — компонента).
2. Все подозрительные места (особенно `%`, `vector`, `bool`, строки, `~`, `++/--`, составные
   присваивания) проверены чтением исходников вручную.
3. Счётчики — эвристические (ориентир для частоты), `file:line` в таблицах — проверенные примеры.
   Наличие в ванильном `.c` считается признаком «компилируется движком DayZ» (модули ванилы
   собираются в продакшене), с оговоркой: это не проверяет *семантику* (например, `bool++` или
   `vector*vector`) — только факт компиляции.

Важные ограничения эвристики:
- `void ~ClassName()` — деструктор, а не оператор `~` (450 ложных срабатываний исключены).
- Дженерики `array<vector>`, `Param1<vector>` дают ложные `vector < ...` / `vector >> ...` — исключены.
- `a + b + "..."` левоассоциативно: примитив слева от `+` в цепочке не означает `int + string`.
- `vector mat[4]; mat[3] = ...` — индекс 3 массива векторов (валидный `vector`), не компонента `v[3]`.
- Дополнительно найдено в Expansion (не ванила): `^=`, `>>=` на `int`.

## KNOWN-GOOD (исключить из тестов)

### Числа (`int`/`float`/`bool`) — бинарные, сравнения, унарные

| Комбинация (оператор × типы) | Примеры `file:line` |
|---|---|
| `int + - * / % int` → int | `1_core/proto/enstring.c:406` (`+`), `:414` (`-`), `2_gamelib/entities/scriptcamera.c:141` (`*`), `3_game/tools/bitarray.c:42` (`/`), `1_core/proto/enscript.c:654` (`%`) |
| `float op float` (`+ - * /`) → float | `1_core/proto/enmath.c:113` (`+`), `1_core/proto/enmath3d.c:513` (`-`), `1_core/proto/endebug.c:178` (`*`), `1_core/proto/enmath.c:110` (`/`) |
| `float op int` и `int op float` (`+ - * /`) | `3_game/worlddata.c:113` (`float + int`), `3_game/worlddata.c:94` (`float - int`), `3_game/constants.c:926` (`float * int`), `3_game/worlddata.c:92` (`float / int`); `3_game/worlddata.c:172` (`int + float`), `1_core/proto/enconvert.c:492` (`int - float`), `2_gamelib/entities/rendertarget.c:59` (`int * float`), `1_core/physics/physics.c:18` (`int / float`) |
| Сравнения `int/float` в любых сочетаниях (`== != < <= > >=`) | `3_game/ppeffects.c:551` (`float > int`), `3_game/objectspawner.c:38` (`float == int`), `3_game/human.c:1189` (`float != int`), `3_game/worlddata.c:153` (`float < int`), `3_game/gui/spacers/autoheightspacer.c:96` (`int > float`), `3_game/gui/spacers/autoheightspacer.c:96` (`int < float`) |
| Унарный `-int`, `-float` | `1_core/proto/enscript.c:652` (`-count`), `1_core/proto/endebug.c:197` (`-size`) |
| `int`/`float` в булевом контексте (`!x`, `x && ...`, `... \|\| x`, `if (x)`) | `4_world/classes/rainprocurementmanager.c:21` (`!int`), `5_mission/dayzintroscenepc.c:29` (`!float`), `4_world/classes/injuryhandler.c:126` (`int && bool`), `4_world/entities/itembase/edible_base.c:398` (`bool && int`), `3_game/tools/component/componentanimalbleeding.c:68` (`float && bool`), `4_world/plugins/pluginbase/plugindiagmenu/weaponliftdiag.c:412` (`int \|\| bool`) |
| Неявные преобразования в `=` и смешанные `+= -= *= /=` | `float = int`: `1_core/proto/enscript.c:178`; `int = float`: `3_game/constants.c:831` (`0.02`); `bool = int`: `3_game/cfggameplaydatajson.c:164` (`= 1`), `3_game/billboardset.c:3` (`= -1`); `int = bool`: `4_world/classes/recipes/recipebase.c:650`; `float = bool`: `3_game/tools/component/componentanimalbleeding.c:57`; `bool == int`: `3_game/billboardset.c:10`; `int += float`: `4_world/classes/contaminatedarea/geyserarea.c:56`, `int -= float`: `4_world/classes/useractionscomponent/actions/continuous/actionrepaircarpart.c:118`; `float += int`: `3_game/gui/effects/radialmenu.c:431`, `float -= int`: `:432`, `float *= int`: `2_gamelib/entities/scriptcamera.c:106`, `float /= int`: `4_world/classes/environment/environment.c:1534` |

### `%` (ваниль: только `int % int`)

| Контекст | Примеры |
|---|---|
| `int % int` → `int`-переменная/поле/param | `1_core/proto/enscript.c:654`, `4_world/entities/itembase/basebuildingbase.c:163` (`int offset`), `5_mission/gui/chat/chat.c:129`, `5_mission/gui/inventorynew/inherited/playercontainer.c:72` (также `:72,:81,:689` и др.) |
| `int % int` в сравнении | `4_world/classes/useractionscomponent/actions/continuous/actionunrestraintarget.c:40` (`(i % 2) == 0`), `3_game/tools/timeconversions.c:64` |
| `int % int` как условие (`if (m_Index % 2)`) | `5_mission/gui/newui/serverbrowsermenu/serverbrowserentry.c:801` |
| `int % int` как аргумент/инициализатор `for` | `5_mission/gui/inventorynew/attachments.c:481` (`SetColumnCount`), `:551` (`for`) |

### `vector` — арифметика, сравнения, компоненты

| Комбинация | Примеры |
|---|---|
| `vector + vector`, `vector - vector` | `1_core/proto/enmath3d.c:508`, `1_core/proto/endebug.c:175` |
| `vector * float`, `float * vector`, `vector * int`, `int * vector` | `1_core/proto/endebug.c:177` (`dir * size`), `1_core/proto/endebug.c:219` (`axisLength * mat[0]`), `4_world/classes/weapondebug.c:321` (`camera_dir * 1000`), `3_game/entities/entityai.c:4113` (`40 * m_TransportHitVelocity`) |
| `vector * vector` (покомпонентно/движково) | `1_core/proto/enconvert.c:465` (`axis * vec`), `:478`, `:492` |
| `vector += vector`, `vector -= vector` | `2_gamelib/entities/scriptcamera.c:125`, `3_game/dayzgame.c:3565` |
| `vector = vector`, `vector = "x y z"` (литерал) | `1_core/proto/enmath3d.c:508`; `1_core/proto/enconvert.c:123` (`Zero = "0 0 0"`) |
| `vector + veclit`, `veclit + vector`, `vector - veclit` | `1_core/proto/endebug.c:204` (`from + "0 0 1"`), `4_world/classes/areadamage/areadamage.c:186`, `4_world/classes/useractionscomponent/actions/continuous/actionbuildoven.c:74` |
| `vector == vector`, `vector != vector` | `3_game/dayzgame.c:3180`, `4_world/static/miscgameplayfunctions.c:1700` |
| `vector == veclit`, `vector != veclit` | `3_game/tools/component/componentenergymanager.c:1078`, `4_world/classes/hologram.c:1457`, `3_game/global/game.c:1223` |
| Унарный `-vector` | `3_game/vehicles/car.c:163` (`-extents * 0.5`), `4_world/classes/bleedingsources/bleedingsource.c:185` |
| `vector` в булевом контексте: `!vector` | `4_world/entities/itembase/gear/tools/fireworkslauncher.c:162` (`if (!m_ExplosionPos)`) |
| Компоненты `v[0..2]` чтение/запись; `v[i]` где `i < 3` | `1_core/proto/enmath3d.c:297-299`, `4_world/entities/scriptedlightbase.c:469` (цикл `i < 3` на 467) |
| `v[0] = float`, `v[0] = int`; `v[0] = expr(float)` | `1_core/proto/enmath3d.c:297`; `3_game/vehicles/car.c:135` (`extents[0] = 2`); `4_world/entities/vehicles/boatscript.c:724-728` |
| `vector a[N]`: элемент `a[3]` (массив векторов, не компонента) | `1_core/proto/enmath3d.c:261` (`mat[3] = vector.Zero`), `4_world/classes/useractionscomponent/actions/singleuse/actionplacefireplaceindoor.c:93` |

### `string` — конкатенация, сравнения, истинность

| Комбинация | Примеры |
|---|---|
| `string + string`, `string += string` | `1_core/proto/enstring.c:120`, `:430` |
| `string + int`, `string + float`, `string + bool`, `string + vector` | `3_game/gameplay.c:1141`; `3_game/systems/inventory/inventorylocation.c:255`; `3_game/http/jsonapistruct.c:86`; `:102` |
| `string == string`, `string != string` | `2_gamelib/entities/scriptmodel.c:20`, `2_gamelib/entities/worldsmenu.c:92` |
| Лексикографические сравнения строк `< <= > >=` | `3_game/services/bioslobbyservice.c:309` (`<`), `5_mission/gui/newui/serverbrowsermenu/serverbrowsertabpc.c:802` (`<=`), `:818` (`>`), `:892` (`>=`) |
| Строка в булевом контексте: `!string`, `string && bool`, `bool && string` | `3_game/dayzgame.c:2329` (`!mission`), `4_world/classes/useractionscomponent/actions/continuous/actionrepaircarpart.c:66` (`slotName && ...`), `4_world/entities/vehicles/carscript.c:2450` (`material && materialOff`), `3_game/effects/destructioneffects/destructioneffectbase.c:47` (`m_HasExplosionDamage && m_AmmoType`) |

### `bool` — логика, сравнения, битовые, арифметика (редкие, но есть)

| Комбинация | Примеры |
|---|---|
| `bool && bool`, `bool \|\| bool`, `!bool`, `bool == bool`, `bool != bool` | `1_core/proto/enmath.c:768`; `3_game/dayzgame.c:2877`; `1_core/proto/enconvert.c:99`; `1_core/proto/enstring.c:404`; `3_game/tools/component/componentenergymanager.c:712` |
| `bool \| bool`, `bool \|= bool`, `bool &= bool`, `int & bool` | `5_mission/gui/inputdevicedisconnectwarningmenu.c:147`; `4_world/classes/useractionscomponent/actions/weapons/firearmactionattachmagazine.c:257`; `3_game/particles/tests/pmtcreationandcleanup.c:81`; `4_world/entities/building/underground/land_warheadstorage_main.c:279` |
| `int + bool`, `bool * float`, `float * bool` | `4_world/classes/contaminatedarea/effectarea.c:278` (`nbRings + outerToggle`); `4_world/entities/dayzplayerimplementaiming.c:457` |
| `bool++` (1 случай), `float++`, `float--` | `3_game/gui/spacers/itemscounter.c:13` (`bool NumberOfItems`); `4_world/classes/playergearspawn/cfgplayerspawnhandler.c:348`; `4_world/entities/itembase/fishingrod_base.c:173` |

### Битовые/сдвиги, унарные, прочие присваивания

| Комбинация | Примеры |
|---|---|
| `int & \| ^ << >> int`, `&=`, `\|=` на int/enum | `1_core/proto/proto.c:349` (`>>`, `&`), `4_world/classes/playerstomach.c:192` (`^`), `1_core/proto/proto.c:312` (`<<`), `1_core/constants.c:42` (`\|`), `4_world/entities/itembase.c:802` (`\|=`), `4_world/entities/gardenbase.c:502` (`&=`) |
| `~int`, `~enum` (битовое НЕ) | `3_game/entities/entityai.c:3146` (`~variable & m_VariablesMask`), `3_game/objectspawner.c:52` (`flags &= ~ECE_DYNAMIC_PERSISTENCY`) |
| `++/--` на `int` (префикс/постфикс) | `1_core/proto/enconvert.c:301` (`i++`), `3_game/tools/bitarray.c:43` (`m_NumOfItems--`) |
| Доп.: `int ^= int`, `int >>= int` (только Expansion) | `DayZ-Expansion-Scripts/.../ExpansionString.c:108`, `.../expansionbitstream.c:453` |

## TEST (запускать на тест-сервере; `[нужно проверить]`)

| Комбинация | Почему подозрительна / что проверить |
|---|---|
| `int % float`, `float % int`, `float % float`, `float %= int`, `%=` вообще | `[нужно проверить]` В ванили 69 строк с `%` — исключительно `int % int` в `int`/сравнении/условии/аргументе; `%=` не встречается ни в ванили, ни в Expansion, ни в devaliada. Проверить, что именно запрещает движок: операнд float, LHS/приёмник float, или `%=` как токен; отдельно `float f = (a % b);` и `int x; x %= 2;`. |
| `%` с `bool`/`vector`/`string` | `[нужно проверить]` В ванили отсутствует; проверить компиляцию каждого типа. |
| `vector / float`, `vector / int`, `vector / vector`, `float / vector` | `[нужно проверить]` В ванили нет прямых `vector`-делений (все найденные `vector.Distance(...) / ...` — это `float / int`). Уточнить, есть ли деление вектора на скаляр/вектор. |
| `vector + float/int`, `vector - float/int`, `vector + stringVar` | `[нужно проверить]` В ванили только `vector ± vector` и `vector ± "x y z"` (литерал-вектор). Проверить скалярный broadcast и строковую переменную. |
| `vector & \| ^ << >>` , `vector % int` | `[нужно проверить]` Отсутствует; вероятно, ошибка компилятора. |
| `vector < vector`, `<=`, `>`, `>=` (и с `float`) | `[нужно проверить]` Прямых сравнений порядка векторов не найдено (найденные примеры — вызовы `vector.Distance/Dot`, возвращающие float). Проверить, запрещены ли `<`/`>` на vector. |
| `vector && bool`, `vector \|\| bool`, `bool && vector` | `[нужно проверить]` `!vector` валиден (`fireworkslauncher.c:162`), но `&&`/`\|\|` с vector в ванили не подтверждены. |
| `v[0] += float`, `v[0] -= ...`, `v[0] *= ...`, `v[0]++`, `v[0]--` | `[нужно проверить]` В ванили **нет ни одного** составного присваивания/инкремента компоненты вектора (только `v[k] = ...`: 380 float, 358 int, 286 прочих; индексы только 0/1/2/i при `i<3`). Проверить компиляцию `v[0] += 1.0; v[0]++;`. |
| `v[3]` у скалярного `vector v` | `[нужно проверить]` Индексы скалярного вектора в ванили только `0`, `1`, `2` и `i` (цикл `i<3`); `v[3]` не встречается. Отдельно проверить компиляцию/поведение (не путать с `vector mat[4]; mat[3]` — это валидный элемент массива). |
| `v[0] = bool`, `v[0] = vector`, `v[0] = stringVar` | `[нужно проверить]` В ванили только `float/int/unknown-float-expr`; проверить несовместимые RHS. |
| `bool + bool`, `bool - bool/int/float`, `bool * bool/int`, `bool / ...`, `bool % ...` | `[нужно проверить]` В ванили есть только `int + bool`, `bool * float`, `float * bool`; остальная арифметика bool не встречается. |
| `bool << int`, `bool >> int`, `bool ^ bool`, `bool & bool`, `~bool`, `-bool`, `bool--`, `++bool` (префикс) | `[нужно проверить]` Для bool есть `\|`, `\|=`, `&=`, постфикс `bool++` (1 случай), но нет сдвигов, `^`, `~`, `-`, `--`, префиксного `++`. |
| `bool = float`, `bool < bool`, `bool <= int` и т.п. | `[нужно проверить]` Есть `bool = int`, `float = bool`, `int = bool`, `bool == int`; обратные/порядковые сравнения bool не встречаются. |
| `string - * / %`, `string & \| ^ << >>`, `~string`, `string++/--`, `-string` | `[нужно проверить]` В ванили строковые операции только `+`, `+=`, сравнения и булево приведение. |
| `string += int/float/bool/vector`, `string -= ...` и др. | `[нужно проверить]` `+=` встречается только с string-RHS; проверить `s += 1; s += true;`. |
| Прямое `int/float/bool + string` (скаляр слева, не в цепочке `string + x`) | `[нужно проверить]` Все «int/float/bool + string» в эвристике — артефакт левоассоциативной цепочки `"..." + x + "..."`; прямых примеров нет. Проверить `1 + "a"`, `1.0 + "a"`, `true + "a"`. |
| `string \|\| bool`, `string \|\| string`, `string < int` | `[нужно проверить]` `string && ...`, `!string`, `string < string` подтверждены; `\|\|` со строкой и сравнение строки с числом — нет. |
| `stringVar` в vector-контексте (`vector v = s; v + s; v == s;`) | `[нужно проверить]` В ванили vector-литералы `"0 0 0"` таковы только как литералы (84 `vector = "x y z"`, 21 `vector + "x y z"` и т.п.); проверить, работает ли конверсия для `string`-переменной. |
| `float & int`, `float \| int`, `float << int`, `float >> int`, `~float`; `string & ...`; `vector` bitwise | `[нужно проверить]` В ванили битовые/сдвиги только int/enum/bool; с float/vector/string нет ни одного (кроме ложных срабатываний дженериков). |
| `bool <<=`, `bool >>=`, `float ^=`, `float >>=`, `<<=` вообще; `%=` | `[нужно проверить]` `<<=` не найден нигде; `%=` — нигде; `^=`/`>>=` найдены только int в Expansion. Проверить `int x; x <<= 1;`, `int y; y ^= 2;`, `float f; f %= 2.0;`. |
| `int *= float`, `int /= float`, `bool += bool/int`, `vector *= float`, `vector /= float`, `vector += float` | `[нужно проверить]` Есть `int +=/= -= float`, `float *=/ /= int`, `vector +=/-= vector`; эти смешанные варианты не встречаются. |
| `++/--` на `string`/`vector`; префиксные `++float`/`++bool`; `!` на `null`-литерале/строке с преобразованием? | `[нужно проверить]` Для `int/float` постфикс есть, `float++/--` и `bool++` встречаются; остальные формы — нет. (`!` на всех 5 скалярных типах уже подтверждён.) |

## Открытые вопросы

- Точная модель исключений `%`: движок, вероятно, проверяет контекст/приёмник (см. `feedback/2026-12-22-percent-float-assignment-not-flagged.md`), но из ванили видно только `int % int` в int-контексте; нужны целевые компиляции.
- Семантика `vector * vector`: компилируется (`enconvert.c:465`), но неясно, покомпонентное умножение или иная операция; важно для линтера, не для допуска.
- Неявные преобразования `int = float` (в т.ч. `const int = 0.02`), `bool = int`, `float = bool`, `int = bool` компилируются в ванили; неясно, есть ли предупреждения/обрезка — проверить на тестовом сервере.
- `!`/`&&`/`||` для `vector`/`string`/`int`/`float` — это null/truthiness-проверка; нужно подтвердить семантику для `vector.Zero` и пустой строки (компиляция уже подтверждена для `!vector`, `!string`, `!int`, `!float`, `string &&`).

## Развилки и решения (для `docs/decisions.md`)

- **Ванильное присутствие = known-good.** Раз все `.c` модулей ванилы собираются в продакшене, комбинация,
  встретившаяся в ванильном коде, исключается из TEST, даже если семантика необычна (`bool++`, `float = bool`,
  `vector * vector`); семантика — отдельный вопрос, не компиляция.
- **Vector-литерал `"x y z"` не считается строкой.** Такие литералы в vector-контексте трактуются как
  `veclit` (валидный `vector`), чтобы не засчитать `vector + "0 0 1"` как `vector + string` и не исключать
  `string`-операции ошибочно. Для `string`-переменной в vector-контексте — отдельный TEST.
- **`vector a[4]` ≠ скалярный `vector a`.** Индекс 3 массива векторов (`mat[3]`, `a[3]`) — валидный `vector`,
  а не компонента; в TEST вынесен только `v[3]` у скалярного `vector`.
- **`%` в ванили — только `int % int`.** 69 строк с `%` проверены вручную; ни одного float-операнда/приёмника,
  `%=` отсутствует. Все float/mixed `%` и `%=` — в TEST.
- **Составные присваивания компонент вектора (`v[0] +=`) в ванили отсутствуют полностью** — вынесены в TEST
  отдельным блоком, несмотря на валидность `v[0] = ...`.
- **Expansion-примеры (`^=`, `>>=`) помечены как дополнительное свидетельство**, не как ванильный факт.

## Уточнения по итогам калибровки (2026-12-22)

Предварительный KNOWN-GOOD/TEST-список выше получен грепом и уточнён прямыми компиляциями
DayZServer 1.30: `docs/research/operator-matrix-2026-12-22/README.md` (+ `summary.md`,
`w5-contexts-summary.md`). Ключевые отличия от предварительных допущений:

| Комбинация | Факт компилятора |
|---|---|
| `vector * int` / `int * vector` | валиден только с int-**литералом** (`7 * va`, `va * 7`); int-переменная (`va * ib`) — ERR во всех контекстах; результат `IBV`, `F/S` ERR |
| `&&` / `||` | любые пары типов (truthiness, включая vector/string) в контекстах `IFB`; `V/S` → `Can't condition to non numeric type` |
| `string + {string,int,float,bool,vector}` | OK только `VS` (S — конкатенация, V → `Z`); `I/F/B` → ERR |
| сравнения и `!` | `IFB`; `V/S` → `Can't condition to non numeric type` |
| `vector ± vector` | `IBV` (I→0, B→false, V→результат); `F/S` ERR; `vector ± veclit` — только `V` |
| `vector * vector` | `IFBV` (V — векторное произведение); `S` ERR |
| `vector * float` / `float * vector` | `IBV`; `F/S` ERR |
| `string - * /` | ERR; `vector / *` — ERR |
| `~` | `~int` — OK `IB`; для не-int компилируется только в `int/bool` (UB), в `F/V/S` → `'~' : illegal on operands of type '<ctx>'` |
| `-string` | `Bad type`; `-bool` OK (`-1`/0); `-vector` — только `V` |
| `v[0]` чтение | OK только `F`-контекст; `I/B/V/S` → `Incompatible parameter` |
| `v[0] op=` / `v[0]++/--` | ERR (`not supported with array accessor []` / `temporary values`) |
| `v[3]` const / `v[i]` dynamic OOB | const — ERR `Subscript out of range`; dynamic — молча `0` |
| `%=` / унарный `+` | `Syntax error` всегда (в языке отсутствуют) |
| compound ICE | `float` LHS с `&= |= ^= <<= >>=` и `vector`/`string` LHS с `*= /= &= |= ^= <<= >>=` → ICE `enf_scriptcompiler.cpp:11363` |
| `=` / init (25 пар) | init = assign-uninit = assign-init; `vector ← только vector`, `string ← только string`; `int/float/bool` взаимозаменяемы (`bool = float` OK); результат **бинарного** оператора в `vector`-контексте → `Z` |
