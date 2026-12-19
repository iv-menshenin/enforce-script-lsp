# Ложный позитив type-checking: `pos = pos + dir * 1.5` (vector * float → «float to vector»)

- **Дата**: 2026-12-19
- **Источник**: `OneShotDevaliada` (Timer/Craft), dayz-dev/orchestrator
- **Команда LSP**: `diagnostics` (`--profile server` / `client`)
- **Severity**: medium (ложный ERROR; обходится компонентной записью, но портит код и путает)

## Симптом
`diagnostics` выдаёт ошибку на корректном коде арифметики вектора:
```c
static vector Pos(vector pos, vector dir)
{
    pos = pos + dir * 1.5;
    return pos;
}
```
```
ERROR     6: Incompatible type in assignment: cannot assign 'float' to 'vector' at line 6
--- 1 errors, 0 warnings, 1 total ---
```
Воспроизводится в обоих профилях (`--profile client` и `--profile server`), если файл не под `#ifdef`.
В рабочем коде `OSD_QuestModule.GetRewardSpawnPos` (server-профиль) это дало ложный ERROR на
`pos = pos + dir * 1.5`; пришлось переписать на покомпонентно:
```c
pos[0] = pos[0] + dir[0] * 1.5;
pos[1] = pos[1] + dir[1] * 1.5;
pos[2] = pos[2] + dir[2] * 1.5;
```
(поведение идентично; обход был сделан, чтобы LSP был чист).

## Ожидание
Выражение `pos + dir * 1.5` должно иметь тип `vector` (или неизвестный/пропускаться
консервативно), без ERROR. Сейчас, судя по тексту, `dir * 1.5` (или вся сумма) выводится как
`float`, и присваивание в `vector` флагуется.

## Минимальное воспроизведение
- Временный файл в `src/mods/OneShotDevaliada/4_World/OSD_TmpVecTest.c`:
  ```c
  class OSD_TmpVecTest
  {
      static vector Pos(vector pos, vector dir)
      {
          pos = pos + dir * 1.5;
          return pos;
      }
  }
  ```
- `/opt/enf-lsp/lsp_query.py --root /home/devalio/dayz/Work/dayz-devaliada --profile client diagnostics src/mods/OneShotDevaliada/4_World/OSD_TmpVecTest.c`
  → `ERROR 6: Incompatible type in assignment: cannot assign 'float' to 'vector'`.
- Реальный кейс: `dayz-devaliada/src/mods/OneShotDevaliada/4_World/OSD_QuestModule.c`
  (`GetRewardSpawnPos`, до фикса — `pos = pos + dir * 1.5`).

## Заметки
- Операторы `vector * float` / `float * vector` и `vector + vector` в Enfusion возвращают
  `vector` (ваниль: `ExpansionStatic`, `PlayerBase.GetDirection()`, десятки мест). Type-checker
  стоит научить хотя бы для `vector`/`float` арифметики (или не проверять выражение при
  неизвестной перегрузке `*`/`+`).
- Наблюдение (не воспроизвелось повторно на стабильном файле): при одновременном запуске двух
  `lsp_query.py` на одном root во время правок один раз пришёл ложный
  `Incompatible parameter 'datas' (expected 'array<OSD_ObjectiveData>', got 'array<OSD_Quest_Config>')`
  в `OSD_QuestModule.c` (server); при последовательном запуске — стабильно `0 errors`. Возможна
  гонка при пересборке workspace/индекса (или hot-reload `config.cpp`); стоит проверить
  изоляцию параллельных запросов/кэша.
