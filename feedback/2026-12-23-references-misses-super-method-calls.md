# `references` не находит вызов `super.Method(...)` (и ссылки на сам вызов) в `modded class`

- **Дата**: 2026-12-23
- **Источник**: проверка скилла `lsp-investigation`, `OneShotDevaliada` + `tR_Custom` (`OSD_ObjectiveDispatch_BanditCamp.c`), оркестратор
- **Команда LSP**: `references`, `implementation`, `hover`
- **Severity**: improvement (ложный негатив при аудите радиуса изменений/вызовов базового метода)

## Симптом

Есть базовый `OSD_ObjectiveDispatch.Check(...)` (`OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c:30`)
и `modded class OSD_ObjectiveDispatch` в `tR_Custom`:
`OSD_ObjectiveDispatch_BanditCamp.c:10` — override `Check`, внутри `:13` —
`return super.Check(player, cond, data, objectiveID, instanceID, linkedItems);`.

Поведение LSP:

```bash
# references от базового Check (колонка имени 14)
$ lsp_query.py --root /home/devalio/dayz/Work/dayz-devaliada \
    references src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c 30 14
→ OSD_ObjectiveDispatch.c:30:14 (decl)
→ OSD_ObjectiveDispatch.c:296:15 (EvaluateObjectiveState)
# отсутствует вызов super.Check в OSD_ObjectiveDispatch_BanditCamp.c:13

# references от override Check (колонка имени 23)
$ lsp_query.py --root ... references src/mods/tR_Custom/tR_Devaliada/4_World/BanditCamp/OSD_ObjectiveDispatch_BanditCamp.c 10 23
→ OSD_ObjectiveDispatch.c:296:15
→ OSD_ObjectiveDispatch_BanditCamp.c:10:23 (decl)
# снова нет :13 (super.Check)

# references прямо на имени Check в super.Check (колонка 17)
$ lsp_query.py --root ... references .../OSD_ObjectiveDispatch_BanditCamp.c 13 17
→ (no references found)
# при этом hover в той же точке резолвит метод:
$ lsp_query.py --root ... hover .../OSD_ObjectiveDispatch_BanditCamp.c 13 17
→ (method) Check(PlayerBase player, ...): Primitive("bool")
```

`implementation` от базового `Check` override находит:
`OSD_ObjectiveDispatch_BanditCamp.c:10:18`; но `references` вызов `super.Check`
не включает ни при запросе от базы, ни от override, ни от самого вызова.

## Ожидание

- `references` от базового метода включает вызовы `super.Method(...)` в
  `modded`/override-классах как ссылки на базовое объявление (и/или как минимум
  `references` в точке `super.Method` возвращает объявление метода, как это делает
  `hover`).
- `references` от override-метода включает базовый метод/его call sites (или
  документированное поведение `--include-base`/`--include-overrides`), чтобы аудит
  «кто вызывает цепочку» не требовал ручного обхода `implementation`.

## Минимальное воспроизведение

- База: `OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c:30` (`static bool Check(...)`).
- Override: `tR_Custom/tR_Devaliada/4_World/BanditCamp/OSD_ObjectiveDispatch_BanditCamp.c:10`.
- Вызов: там же `:13` — `return super.Check(player, cond, data, objectiveID, instanceID, linkedItems);`.
- Проверено с `--profile client` и `--profile server` (результат одинаковый).

## Заметки

- Не путать с `references` по полю/типизированному параметру в
  `2026-12-20-references-field-misses-modded-class-consumer.md` (там пропуск через
  typed parameter; здесь — именно `super`-вызов).
- В скилле `lsp-investigation` зафиксировано правило: всегда сочетать `references`
  с `implementation` от базового объявления и не делать вывод «нет вызовов» только
  по `references`.

## Что сделано (2026-12-23)

| Что | Реализация |
|---|---|
| `super` в индексе | `src/index.rs` `resolve_object_type("super")`: если `enclosing_class` в том же `usage.uri` объявлен как `modded class X` — цель = origin `X` (при явном `extends Y` — `Y`); иначе прежний `class_parents[X]`. Проверка строго по `usage.uri`, чтобы не путать base/modded одного класса из разных модулей. |
| `references` и modded-цепочка | `src/lsp.rs`: `collect_identity_declaration_spans_with_modded(..., include_modded_chain=true)` для `references` включает декларации одного `m:Class:member` из других модулей, если класс участвует в `modded`-цепочке; rename/prepare-rename остаются со строгим module-фильтром. |
| Тесты | `src/index.rs`: `modded_class_super_call_resolves_to_origin_member`, `normal_inherited_super_call_resolves_to_base_member`, `modded_class_with_explicit_extends_super_resolves_to_parent`; `src/lsp.rs`: `test_identity_declaration_spans_include_modded_origin_for_references`. |

E2E (`dayz-devaliada`, новый бинарник): `references` от base `OSD_ObjectiveDispatch.Check` (30:14), от override `OSD_ObjectiveDispatch_BanditCamp.c:10:23` и прямо на `super.Check` (13:17) возвращают одинаковый набор из 5 локаций: `OSD_ObjectiveDispatch.c:30:14`, `:312:15`, `OSD_QuestModule.c:4468:52`, `OSD_ObjectiveDispatch_BanditCamp.c:10:23`, `:13:17`.
