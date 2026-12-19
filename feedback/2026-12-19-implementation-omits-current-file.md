# `implementation` не включает текущий файл при запросе из него самого

- **Дата**: 2026-12-19
- **Источник**: `OneShotDevaliada` (Target damage / AllowedWeapon), dayz-research/dayz-dev/orchestrator
- **Команда LSP**: `implementation` (`--root /home/devalio/dayz/Work/dayz-devaliada --profile server`)
- **Severity**: medium (неполная выдача / асимметрия между точками входа)

## Симптом
`textDocument/implementation` на `override`-методе, вызванный из файла с `modded class`,
**не включает сам этот файл** в список реализаций, хотя при вызове из объявления базового
метода (ваниль/Expansion) этот же файл в выдаче есть.

Воспроизведение на `ZombieBase.EEKilled`:

```bash
# из своего файла (OSD_KillHook.c:99 — override void EEKilled(Object killer))
/opt/enf-lsp/lsp_query.py --root /home/devalio/dayz/Work/dayz-devaliada --profile server \
  implementation src/mods/OneShotDevaliada/4_World/OSD_KillHook.c 99 16

# выдача: 4 Expansion-локации (AI/ZombieBase.c:43, Core/...:126, Hardline/...:15,
# Quests/...:194), самого OSD_KillHook.c:99 в списке НЕТ.

# из ванильного базового объявления EntityAI.EEKilled (entityai.c:1104)
/opt/enf-lsp/lsp_query.py --root /home/devalio/dayz/Work/dayz-devaliada --profile server \
  implementation "/mnt/deep-space/Steam/steamapps/compatdata/830640/pfx/drive_c/users/steamuser/Documents/DayZ Projects/scripts/3_game/entities/entityai.c" 1104 9

# выдача: 59 локаций, включая:
#   src/mods/OneShotDevaliada/4_World/OSD_KillHook.c:99:11
#   src/mods/OneShotDevaliada/4_World/OSD_KillHook.c:114:11
#   src/mods/OneShotDevaliada/4_World/PlayerBase.c:26:11
```

Аналогично для `AnimalBase.EEKilled` и `PlayerBase.EEKilled`: из своего файла свой override
отсутствует, из базового/ван ильного объявления — присутствует.

## Ожидание
`implementation` должен возвращать одинаковый набор реализаций независимо от того, из какого
файла/объявления того же метода он вызван (включая собственный `override` в текущем файле,
если LSP считает его реализацией). Либо явно документировать семантику (например, «включает
только наследников типа, без текущего объявления») и не давать асимметрию между базовым
объявлением и override-объявлением.

## Заметки
- Это не семантика «только наследники»: `ZombieBase.EEKilled` в `modded class` — такой же
  hook того же класса `ZombieBase`; из ванильного `EntityAI.EEKilled` LSP включает и Expansion,
  и OSD-реализации, а из OSD-файла — только Expansion (свой файл выпадает).
- Обходной путь для ревью/разработки: вызывать `implementation` от ванильного/Expansion
  базового объявления (или использовать `rg "override .*EEKilled"`).
