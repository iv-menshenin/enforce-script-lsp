# Дублирующийся класс в разных модах монорепо + intermittent ложные ошибки (в т.ч. при параллельных запросах)

- **Дата**: 2026-12-19
- **Источник**: `OneShotDevaliada` (Timer/Craft rework), dayz-dev/orchestrator
- **Команда LSP**: `diagnostics` (`--root /home/devalio/dayz/Work/dayz-devaliada`, `--profile server`)
- **Severity**: high (ложные ERROR в активном коде; нестабильность результата)

## Симптом
В монорепо `dayz-devaliada` под root есть два мода с одноимённым классом:
- `src/mods/OneShot/scripts/Mission/4_World/Classes/Quest/QuestInstance.c` — `class OSD_QuestInstance` (старый мод, `m_Objectives: array<OSD_Objective_Config>`);
- `src/mods/OneShotDevaliada/4_World/OSD_QuestInstance.c` — `class OSD_QuestInstance` (актуальный мод, `m_Objectives: array<OSD_ObjectiveData>`).

При `--root /home/devalio/dayz/Work/dayz-devaliada --profile server diagnostics
src/mods/OneShotDevaliada/4_World/OSD_QuestModule.c` периодически выдаётся ~18 ложных ошибок:
```
Incompatible parameter 'datas' (expected 'array<OSD_ObjectiveData>', got 'array<OSD_Objective_Config>')
```
— `OSD_QuestInstance` резолвится в класс из соседнего мода `OneShot` вместо класса того же
мода, которому принадлежит диагностируемый файл. При `--root src/mods/OneShotDevaliada` —
стабильно `0 errors` в обоих профилях; при `--root` на корень репо иногда `0 errors`,
иногда 18 ошибок (нестабильно).

Также при одновременном запуске двух `lsp_query.py` на одном root (последовательные запросы —
стабильно 0) один раз пришла та же ложная ошибка `array<OSD_Objective_Config>`. Похоже на гонку
при пересборке workspace/lenient-индекса или на недетерминированный выбор класса-дубля.

## Ожидание
1. При разрешении имени класса отдавать приоритет объявлению из модуля, которому принадлежит
   текущий файл (`config.cpp` его `files[]`), либо явно диагностировать дублирующееся имя класса
   между модулями (warning) и не давать молчаливое ложное `Incompatible parameter`.
2. Параллельные `lsp_query.py` на одном root не должны влиять друг на друга (изоляция
   workspace/индекса/кэша или сериализация/снапшот).

## Минимальное воспроизведение
- `lsp_query.py --root /home/devalio/dayz/Work/dayz-devaliada --profile server diagnostics
  src/mods/OneShotDevaliada/4_World/OSD_QuestModule.c`
  (повторить несколько раз / параллельно; сравнить с
  `--root src/mods/OneShotDevaliada`).
- Классы-дубли: см. пути выше.

## Заметки
- Полезные подтверждения нового LSP в этой задаче: корректно пойман function-scoped дубль
  переменной `have` в `OSD_ObjectiveDispatch.Check` (Target+Craft в одном методе → ошибка с
  `previous declaration at line ...`, исправлено на `craftHave`), корректно ловятся
  `Widget.Hide`, `Object.IsSetForDeletion`, `string.ToLower()` → `int`, `array.Contains`;
  профили `client`/`server` и `--root`/`--verbose` работают.
- Единственный воспроизводимый ложный позитив по типам — `vector * float` (см.
  `2026-12-19-vector-mul-scalar-false-positive.md`).

## Повтор 2026-12-20: класс из чужого/legacy-мода, когда в модуле файла своего объявления нет
Добавление `ReputationReward` в `tR_Custom` (`modded class OSD_QuestConfig` +
`DM_OSD_QuestModule_Server.c`): `diagnostics --profile server` для
`src/mods/tR_Custom/tR_Devaliada/4_World/BanditCamp/DM_OSD_QuestModule_Server.c` даёт 11 ложных
ошибок:
```
Undefined member 'm_State'/'m_PlayerID'/'m_InstanceID'/'m_QuestID' on type 'OSD_QuestInstance'
```
(строки 69, 71, 80, 83, 85, 94, 100, 115 — и старые, и новая). `--no-cache` не помогает.
Причина: в монорепо два `OSD_QuestInstance`: актуальный
`OneShotDevaliada/4_World/OSD_QuestInstance.c` (его требует `tR_Custom` через `requiredAddons`:
`OneShotDevaliada`) и старый `OneShot/scripts/Mission/4_World/Classes/Quest/QuestInstance.c`;
для файла `tR_Custom` в его модуле своего `OSD_QuestInstance` нет, и fallback выбирает
legacy-класс `OneShot` (детерминированно по URI), а не модуль-зависимость `OneShotDevaliada`.
Для файлов самого `OneShotDevaliada` приоритет same-module работает (0 ошибок).

Ожидание: если в модуле редактируемого файла объявления нет — при выборе дубля учитывать
`requiredAddons`/порядок загрузки (для `tR_Custom` → `OneShotDevaliada`), либо выдавать
ambiguity warning вместо молчаливого выбора чужого класса. Как минимум — не выбирать
legacy-мод, не входящий в зависимости текущего.
