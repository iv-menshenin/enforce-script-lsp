# diagnostics не ловит `string.ToLower()` как `int` (мутирующий метод вместо строки)

- **Дата**: 2026-12-19
- **Источник**: `OneShotDevaliada` (QuestBots/боты), dayz-dev/orchestrator
- **Команда LSP**: `diagnostics` / `hover`
- **Severity**: critical (ошибка компиляции World-модуля, сервер падает SIGSEGV)

## Симптом
`diagnostics` по `OneShotDevaliada/4_World/OSD_QuestModule.c` и `OSD_QuestBotRegistry.c` —
**0 errors, 0 warnings**. Серверный компилятор:
```
SCRIPT (E): @"OneShotDevaliada/4_World/osd_questmodule.c,381": Incompatible parameter 'classKey'
SCRIPT (E): @"OneShotDevaliada/4_World/osd_questmodule.c,384": Incompatible parameter 'traderKey'
```
Код:
```c
string classKey = bot.ClassName.ToLower();
string traderKey = "";
if (bot.TraderFile != "")
    traderKey = bot.TraderFile.ToLower();
```
`string.ToLower()` — `proto int ToLower();` (`1_core/proto/enstring.c:171`): метод **мутирует
строку на месте** и возвращает `int`, а не строку. Ожидаемая идиома:
```c
string classKey = bot.ClassName;
classKey.ToLower();
```
В `OSD_QuestBotRegistry.c` аналогично `"c:" + objType.ToLower() + "|" + market.m_FileName.ToLower()`
— компилируется молча (конкатенация `string + int`), но даёт неверный ключ (число вместо строки)
и **мутирует поле** `market.m_FileName` (баг без ошибки).

## Ожидание
- `diagnostics` должен выдавать ошибку несовместимости типов при присваивании результата
  `ToLower()` в `string` (и предупреждать при использовании в строковой конкатенации).
- `hover`/`goto` по `ToLower()` должен показывать `proto int ToLower()` (мутирующий, возвращает
  `int`), чтобы ловушка была видна.
- Полезно отдельное правило/подсказка: «`ToLower()`/`ToUpper()` мутируют строку, возвращают int».

## Минимальное воспроизведение
- Файл: `dayz-devaliada/src/mods/OneShotDevaliada/4_World/OSD_QuestModule.c` (строки ~381/384 до фикса),
  `4_World/OSD_QuestBotRegistry.c` (~118–122).
- Прото: `scripts/1_core/proto/enstring.c:163-171` (`int i = str.ToLower(); proto int ToLower();`).
- Живые примеры правильного использования в ванили: `3_game/global/game.c:1463`
  (`cfg_parent_name.ToLower();` отдельной строкой).

## Заметки
- Связано с `2026-12-16-native-method-signatures-missing.md` (нативные/proto-методы не
  индексируются), но здесь важнее именно возвращаемый тип/мутация, а не отсутствие hover.

## Статус после ответа LSP-разработчика (index.md)
- **Исправлено (основное):** `string.ToLower()` резолвится из `1_core/proto/enstring.c` как `proto int ToLower()`. Hover показывает `ToLower(): int`; `string x = s.ToLower()` даёт `Incompatible type`, передача `s.ToLower()` в `string`-параметр — `Incompatible parameter`. Root-проблема тоже закрыта (автоопределение root + настройки `dayz-devaliada`).
- **Исправлено (линтер):** `ToLower()`/`ToUpper()` в строковой конкатенации (`"c:" + objType.ToLower()`) теперь дают WARNING линтера: «mutates the string in place and returns int; do not use it in a string '+' concatenation». Отдельной подсказки «мутирует строку, возвращает int» в hover нет — тип (`int`) и сообщение линтера достаточны.
