# LSP не учитывает defines проекта и не проверяет ветки `#ifdef` — 0 errors на коде, который не компилируется сервером

- **Дата**: 2026-12-19
- **Источник**: `OneShotDevaliada` (квесты: COT-гейт, Expansion-боты, action), dayz-dev/orchestrator
- **Команда LSP**: `diagnostics`
- **Severity**: high (LSP выдаёт 0 errors по файлам, но сервер падает с `Can't compile "World" script module!`)

## Симптом
`diagnostics` по всем `.c` `OneShotDevaliada` — **0 errors, 0 warnings**, при этом серверный
компилятор (с реальными define'ами из CfgMods/preload) нашёл ошибки:
- `OneShotDevaliada/4_World/osd_questmodule.c(381): Incompatible parameter 'classKey'`
- `OneShotDevaliada/4_World/osd_questmodule.c(384): Incompatible parameter 'traderKey'`
- `OneShotDevaliada/4_World/osd_questbotregistry.c(34): Undefined function 'Object.IsSetForDeletion'`

Отдельно: LSP **не видит символы в `#ifdef`-ветках**, которые реально компилируются в стеке:
- `4_World/OSD_Cot.c` — `#ifdef SERVER` + `#ifdef JM_COT`: `CommunityOnlineToolsBase`,
  `GetCommunityOnlineToolsBase()`, `GetPermissionsManager()` — `goto` по ним не находит
  определения (COT-файлы не индексируются/не видны под define'ами);
- `4_World/OSD_QuestBotNpc.c` — `#ifdef EXPANSIONMODAI` / `#ifdef EXPANSIONMODCORE`:
  `modded class eAIBase` / `ExpansionNPCBase` / `ExpansionStaticObjectBase` — методы/поля
  Expansion-классов не резолвятся;
- `#ifndef SERVER` / `#ifdef OSD_QUEST_DEBUG` — LSP не знает, какая ветка активна, поэтому
  не проверяет ни одну полноценно (ошибки в `#ifdef JM_COT`/`EXPANSIONMOD*` не находятся).

Сервер реально компилирует с define'ами: `DAYZ_1_30,SERVER,PLATFORM_LINUX,...`, плюс define'ы
`CfgMods.defines[]` всех модов (`JM_COT`, `EXPANSIONMODAI`, `EXPANSIONMODQUESTS`,
`EXPANSIONMODMARKET`, `EXPANSIONMODCORE`, `ENFUSION_AI_PROJECT`, `CF_MODSTORAGE`, ... — см.
строку `Module: World; ... defines: "..."` в `script_*.log`) и `#define` из preload-файлов
Expansion (`0_DayZExpansion_*_Preload/Common/*_Defines.c`).

## Ожидание
1. LSP должен подхватывать define'ы из `CfgMods.defines[]` (и preload `Common`-файлов) всех
   загруженных модов из папки DayZServer/модов, чтобы `#ifdef`-ветки реально проверялись.
2. Для каждого файла диагностика должна проверять **активную** ветку (при текущем стеке —
   `SERVER`, `JM_COT`, `EXPANSIONMOD*`, `CF_MODSTORAGE`, ...); желательно уметь проверять и
   альтернативные ветки (напр., без `JM_COT`/`EXPANSIONMOD*`) — для совместимости сборок.
3. Без этого `diagnostics` по модам с `#ifdef`-интеграциями бесполезен: ошибки в активных
   ветках всплывают только на рантайм-компиляторе сервера (SIGSEGV).

## Минимальное воспроизведение
- Файлы: `dayz-devaliada/src/mods/OneShotDevaliada/4_World/OSD_Cot.c`,
  `4_World/OSD_QuestBotNpc.c`, `4_World/OSD_QuestBotRegistry.c`, `4_World/OSD_QuestModule.c`.
- Конфиг мода: `src/mods/OneShotDevaliada/config.cpp` (`CfgMods.OneShotDevaliada.defines[]` —
  `OSD_QUEST_DEBUG`, `OSD_DEBUG_ROUNDTRIP_ADDLATENCY`, `CF_MODSTORAGE`; `requiredAddons` —
  `JM_CF_Scripts`, без `JM_COT`/Expansion).
- В `OSD_QuestBotRegistry.c` строка 34 (до фикса): `if (!obj || obj.IsSetForDeletion())` для
  `Object obj` — LSP 0 errors, сервер: `Undefined function 'Object.IsSetForDeletion'`.
- В `OSD_QuestModule.c` строки 381/384: `string classKey = bot.ClassName.ToLower();` —
  `string.ToLower()` возвращает `int` (`1_core/proto/enstring.c:171`), LSP 0 errors, сервер:
  `Incompatible parameter 'classKey'`.

## Заметки
- Частично связано с `2026-12-18-module-files-not-indexed.md` (модули модов не индексируются),
  но здесь отдельная проблема: даже при индексации всех ванильных/модовых файлов нужен учёт
  `CfgMods.defines[]` и preload-`#define`, иначе активные ветки `#ifdef` не проверяются.
- Рекомендация: добавить в LSP конфиг/автоподхват `defines` (из `script_*.log` или из
  `config.cpp`/preload-файлов модов) и выводить diagnostic-ошибки с указанием, в какой
  `#ifdef`-ветке они найдены.

## Статус после ответа LSP-разработчика (index.md)
- **Исправлено (основное):** `#define`/`#undef` в лексере; `defines[]` из `config.cpp` (включая dependency-моды) и preload `#define` (`*_Defines.c`/`*Preload*`) собираются в `Workspace::defines_for`; профили `client`/`server` (`serverDefines` по умолчанию `["SERVER"]`), `lsp_query.py --profile client|server`; диагностика активного профиля; lenient-индекс по обоим профилям; live-переключение `enforceScriptLsp.setDefinesProfile`; hot reload `config.cpp`.
- Root-проблема тоже закрыта: `lsp_query.py` автоопределяет root и читает `.vscode/settings.json`; `.vscode/settings.json` `dayz-devaliada` обновлён (COT root + Expansion defines).
- **Остаётся (следующий этап):** проверка альтернативных `#ifdef`-веток (например, без `JM_COT`/`EXPANSIONMOD*`) и произвольных наборов define'ов; автосбор defines из `script_*.log`/автосканирования `DayZServer` — сейчас defines берутся только из config/preload/settings.
