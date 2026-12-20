# Defines из вложенных `config.cpp` dependency-модулей не собираются автоматически

- **Дата**: 2026-12-20
- **Источник**: ревью `ReputationReward` (`tR_Custom`), dayz-reviewer
- **Команда LSP**: `diagnostics --root /home/devalio/dayz/Work/dayz-devaliada --profile server`
- **Severity**: improvement (средний приоритет; молчаливое пропускание `#ifdef`-кода)

## Симптом
В `tR_Custom` (`DM_OSD_QuestModule_Server.c`) используется
`#ifdef EXPANSIONMODHARDLINE` (Hardline добавлен в `requiredAddons`). При
`diagnostics` без `--define EXPANSIONMODHARDLINE` LSP молча не проверяет строки внутри этой
ветки: выдаются только 11 ложных `OSD_QuestInstance` (или 11 вместо 13 ошибок), а часть
Hardline-вызовов (`GetExpansionSettings().GetHardline()`, `Expansion_AddReputation`,
`Expansion_GetReputation`, `UseReputation`) вообще не анализируется. С
`--define EXPANSIONMODHARDLINE` проверка идёт (новых ошибок в Hardline-ветке нет).

Причина: define `EXPANSIONMODHARDLINE` объявлен в
`DayZ-Expansion-Scripts/DayZExpansion/Hardline/Scripts/config.cpp`
(`CfgMods` → `defines[] = {"EXPANSIONMODHARDLINE"}`), но dependency root указывает на корень
`DayZ-Expansion-Scripts`, и LSP не собирает `defines[]` из **вложенных** `*/Scripts/config.cpp`
(подпапок dependency root). В `.vscode/settings.json` `defaultDefines` перечислены
`EXPANSIONMODCORE/AI/QUESTS/MARKET`, но `EXPANSIONMODHARDLINE` нет — и он не подтягивается
автоматически.

## Ожидание
`Workspace::defines_for` (сбор defines из dependency roots) должен находить `config.cpp`
вложенных script-модулей внутри dependency root (как минимум `config.cpp` с `CfgPatches`/
`CfgMods.defines[]` в подпапках) и добавлять их define'ы глобально, чтобы `#ifdef`-ветки
анализировались без ручного `--define`. Либо при отсутствии defines из известного
dependency-модуля — предупреждать, что ветка не проверяется.

## Минимальное воспроизведение
- `diagnostics src/mods/tR_Custom/tR_Devaliada/4_World/BanditCamp/DM_OSD_QuestModule_Server.c
  --root /home/devalio/dayz/Work/dayz-devaliada --profile server` → Hardline-ветка не
  анализируется (без `EXPANSIONMODHARDLINE`).
- `--define EXPANSIONMODHARDLINE` → ветка анализируется; `hover` резолвит
  `GetHardline(...): ExpansionHardlineSettings`, `Expansion_AddReputation(int): void`,
  `Expansion_GetReputation(): int`.
- Обходной путь для workspace: добавить `"EXPANSIONMODHARDLINE"` в
  `enforceScriptLsp.defaultDefines` в `.vscode/settings.json`.
