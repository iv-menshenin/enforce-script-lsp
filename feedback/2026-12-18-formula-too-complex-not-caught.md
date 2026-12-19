# diagnostics не ловит «Formula too complex» (длинная цепочка `+`/`||`/`&&`)

- **Дата**: 2026-12-18
- **Источник**: клиентские логи HUD (dayz-dev), `OneShotDevaliada`
- **Команда LSP**: `diagnostics`
- **Severity**: critical (клиент не компилирует модуль, `Can't compile "World" script module!`)

## Симптом
`diagnostics` по `OSD_QuestModule.c` — **0 errors** (только `Undefined identifier`-warnings),
а клиент на старте выдаёт:

```
SCRIPT (E): @"OneShotDevaliada/4_World/osd_questmodule.c,1271": Formula too complex
SCRIPT (E): @"OneShotDevaliada/4_World/osd_questmodule.c,1271": Incompatible parameter 'InstanceID'
SCRIPT (E): @"OneShotDevaliada/4_World/osd_questmodule.c,1346": Bad type 'OSD_JsonConfig'
SCRIPT (E): Can't compile "World" script module!
OneShotDevaliada/4_World/osd_questmodule.c(1271): Formula too complex
```

В `botorama/docs/codeguide.md` записано, что LSP ловит `Formula too complex` — здесь **не поймал**.
`Incompatible parameter 'InstanceID'` (та же строка) и `Bad type 'OSD_JsonConfig'` (строка 1346,
другой метод) — каскад после ошибки компилятора; LSP не сказал ничего и про них.

## Ожидание
Линт-правило/диагностика на «слишком длинное выражение»: число операндов в одной цепочке
бинарных операторов `+` (конкатенация строк), а также `||`/`&&` (булевы цепочки) больше
~8–10 → diagnostic (`Formula too complex`). В Enfusion компилятор падает на длинных формулах:
- длинная конкатенация строк: `"a" + x + "b" + y + ...` (> ~8–10 слагаемых);
- длинная булева цепочка: `A || B || C || ...` (живой пример — ~23 `IsInherited` в `BastionPrisoner.c`).

## Минимальное воспроизведение
- Файл: `dayz-devaliada/src/mods/OneShotDevaliada/4_World/OSD_QuestModule.c` (до фикса — строка 1271)
- В одном `OSDMissionLog.Print(...)` было 20 слагаемых (19 операторов `+`):

```c
OSDMissionLog.Print("client: sync entry inst=" + entry.InstanceID + " quest=" + entry.QuestID
    + " state=" + entry.State + " config=" + dbgSrvCfg + " cfgId=" + dbgSrvCfgId
    + " titleLen=" + dbgSrvTitleLen + " cfgObjectives=" + dbgSrvObj
    + " complete=" + dbgSrvCompl + " cancelled=" + dbgSrvCanc);   // 19 '+'
```

Фикс — разбить на накопление строки частями по ≤3 `+` в выражении:

```c
string dbgSrvLine = "client: sync entry inst=" + entry.InstanceID + " quest=" + entry.QuestID;
dbgSrvLine = dbgSrvLine + " state=" + entry.State + " config=" + dbgSrvCfg + " cfgId=" + dbgSrvCfgId;
dbgSrvLine = dbgSrvLine + " titleLen=" + dbgSrvTitleLen + " cfgObjectives=" + dbgSrvObj;
dbgSrvLine = dbgSrvLine + " complete=" + dbgSrvCompl + " cancelled=" + dbgSrvCanc;
OSDMissionLog.Print(dbgSrvLine);
```

## Заметки
- В той же порции логов были ещё строки с 7–13 `+` (потенциально тоже `Formula too complex`,
  но модуль 5_Mission не дошёл до компиляции после падения World): они тоже разбиты.
  Правило: ≤6 конкатенаций на выражение.
- AddonBuilder это не ловит (билд `exit=0`), ошибка только на рантайм-компиляции скриптов
  клиента/сервера. Причём сервер не компилирует `#ifndef SERVER`-ветки — ошибка вылезла
  только на клиентском логе.
- Важно: компилятор падает на **первой** такой ошибке модуля и обрывает компиляцию — остальные
  потенциальные ошибки модуля (и других модулей, вроде Mission) не сообщаются. Поэтому
  pre-flight линт на длину выражений реально закрывает целый класс «слепых» циклов.
