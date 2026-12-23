# `super.Method()` в `modded class` с конструктором ложно резолвится в родителя (`ManBase`)

- **Дата**: 2026-12-23
- **Источник**: проверка на `dayz-devaliada` (`OneShot/scripts/Core/4_World/PlayerBase.c:84`), оркестратор
- **Команда LSP**: `diagnostics`
- **Severity**: improvement (ложный ERROR; не регресс F1–F5, логика `super` с `lookup(current)` — с `fc3508f` 2026-12-19)

## Симптом

```c
modded class PlayerBase
{
    void PlayerBase() { ... }  // конструктор с именем класса

    override void OnUnconsciousStop(int pCurrentCommandID)
    {
        super.OnUnconsciousStop(pCurrentCommandID);   // строка 84
    }
}
```

`diagnostics` (client и server):
```
ERROR 84: Undefined member 'OnUnconsciousStop' on type 'ManBase' at line 84
  (exists on derived class 'PlayerBase'; cast first, e.g. PlayerBase.Cast(...))
```
В vanilla/Expansion `OnUnconsciousStop` объявлен в `PlayerBase`; `super` в `modded class PlayerBase` должен ссылаться на origin `PlayerBase`, а не на `ManBase`.

## Причина

`src/semantic.rs` в `expr_type_ref` и `resolve_expr_type_semantic` определял modded так:
```rust
let is_modded = self.symbol_table.lookup(current).is_some_and(|s|
    s.kind == SymbolKind::Class && s.modifiers.iter().any(|m| m == "modded"));
```
В `analyze_class` члены класса лежат в собственном scope; при наличии конструктора `void PlayerBase()` `lookup("PlayerBase")` из тела метода возвращает конструктор (`SymbolKind::Method`), а не глобальный class-символ. Условие `kind == Class` ложно → `is_modded = false` → `super` трактуется как `parent_of("PlayerBase")` = `ManBase`, у которого нет `OnUnconsciousStop`.

## Ожидание

- `modded class X` без `extends`: `super` → origin `X` (в т.ч. при наличии конструктора/метода-тёзки);
- `modded class X extends Y`: `super` → `Y`;
- обычный класс: `super` → родитель.

## Минимальное воспроизведение
- `dayz-devaliada/src/mods/OneShot/scripts/Core/4_World/PlayerBase.c:84`;
- `python3 tools/lsp_query.py --root /home/devalio/dayz/Work/dayz-devaliada diagnostics <file>` → 1 error (было).

## Что сделано (2026-12-23)

| Что | Реализация |
|---|---|
| Определение цели `super` | `src/semantic.rs`: в `SemanticAnalyzer` добавлен `current_class_super_target_is_self` (save/restore в `analyze_class`), выставляется как `is_modded && class.extends.is_none()`. Обе ветки `Expression::Super` (`expr_type_ref`, `resolve_expr_type_semantic`) больше не используют `symbol_table.lookup(current)`: origin `X` для modded без `extends`, `parent_of(X)` для modded с явным `extends` и обычных классов (согласовано с `index.rs::resolve_object_type("super")`). |
| Тесты | `src/semantic.rs`: репро с конструктором (`test_modded_super_with_constructor_uses_origin_class`), без конструктора, не-modded `super` (валидный/отсутствующий член), `modded class X extends Y`. Rust: 386 passed (+5). |
| E2E | `OneShot/.../PlayerBase.c`: 0 errors (client/server). Регресс old-vs-new по `dayz-devaliada`, `dayz-devaliada-exp`, `botorama`, `@AutoCarMod` (902 проектных `.c` × client/server): added 0; removed — 4 уникальных ложных `super.*` в modded-классах с конструктором: `OneShot/.../PlayerBase.c:84` (`ManBase.OnUnconsciousStop`), `ColdZero/.../Weapon_Base.c:206` (`Weapon.OnFire`), `OneShot/.../CarScript.c:52` (`Car.SetActions`), `botorama/src/reg/4_World/modded_PlayerBase.c:17` (`ManBase.Save`). |
