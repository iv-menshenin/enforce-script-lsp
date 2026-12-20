# hover по параметру функции/метода возвращает пусто (нет типа)

- **Дата**: 2026-12-20
- **Источник**: ревью HUD-модели `OneShotDevaliada` (dayz-reviewer)
- **Команда LSP**: `hover`
- **Severity**: improvement (низкий приоритет; на диагностику/навигацию не влияет)

## Симптом
`hover` на локальном параметре функции возвращает `(no hover info)`, хотя тип известен из
сигнатуры:
```
lsp_query.py --root /home/devalio/dayz/Work/dayz-devaliada --profile client hover \
  src/mods/OneShotDevaliada/4_World/OSD_QuestModule.c 5011 21
```
(профиль `server` — то же). Код:
```c
void ReconcileHudQuestSelection(map<string,int> oldStartedByQuest)
{
    ...
    bool wasStarted = (oldStartedByQuest && oldStartedByQuest.Contains(m_HudQuestID));
    //                  ^ параметр oldStartedByQuest — hover пусто
```
Ожидался тип `map<string,int>` (аналогично hover по параметрам/полям класса, который работает).

## Ожидание
`hover` по параметру функции/метода (и, желательно, по локальной переменной) показывает
объявленный тип/сигнатуру: `(parameter) oldStartedByQuest: map<string,int>`.

## Минимальное воспроизведение
- Файл: `dayz-devaliada/src/mods/OneShotDevaliada/4_World/OSD_QuestModule.c:4984` (объявление)
  и `:5011` (использование), параметр `oldStartedByQuest`.
- Параметр используется в `&&`/`Contains`, ошибок `diagnostics` нет (0 errors/0 warnings
  в обоих профилях), `references`/goto по нему не проверялись.

## Заметки
Низкий приоритет: не мешает диагностике/ревью; зафиксировано для полноты (ревьюер отметил
как необязательное). Возможно, связано с резолвом типов локальных символов/параметров в
контексте составного выражения.


## Проверка 2026-12-20 (по новым логам)
Не баг LSP: в запросе `5011 21` колонка `21` (1-based, табы считаются как 1 символ)
попадает на пробел после `=` перед `(`.
- В JSONL-логе `lsp-46927-...jsonl` / `lsp-47048-...jsonl`:
  `{"method":"hover","line":5011,"character":21,"result":"miss","branch":"symbol",
  "reason":"position_out_of_bounds_or_not_identifier",
  "line_text":"\t\t\tbool wasStarted = (oldStartedByQuest && oldStartedByQuest.Contains(m_HudQuestID));"}` —
  `character=21` это пробел (0-based индекс 20), до `oldStartedByQuest` (1-based 23) два символа.
- Hover на корректной колонке работает:
  - `hover OSD_QuestModule.c 5011 23` → `(parameter) oldStartedByQuest: Template("map", [Primitive("string"), Primitive("int")])`;
  - `hover OSD_QuestModule.c 4984 50` (объявление) → то же самое.
- Замечание закрыто как неверная колонка в команде; для usage-строки нужно `5011 23` (или использовать
  редактор/`goto`/`references`).
