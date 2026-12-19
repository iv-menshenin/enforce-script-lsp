# diagnostics не ловит «Multiple declaration of variable» (foreach-переменные метод-скоупны)

- **Дата**: 2026-12-16
- **Источник**: атом 3 реврайта квестов (dayz-dev), `OneShotDevaliada`
- **Команда LSP**: `diagnostics`
- **Severity**: critical (рантайм-падение сервера, SIGSEGV)

## Симптом
`diagnostics` по файлу — **0 errors / 0 warnings**, но на старте сервера рантайм-компилятор
выдаёт `SCRIPT (E): Multiple declaration of variable 'pd'`, модуль не грузится, сервер падает
(SIGSEGV / exit 139).

## Ожидание
Дубли объявления локальной/`foreach`-переменной в пределах одного метода должны давать
diagnostic. В Enfusion переменные цикла `foreach (T var : ...)` имеют **скоуп всего метода**
(не блока), поэтому два `foreach` с одинаковым именем переменной в одном методе — это
`Multiple declaration`.

## Минимальное воспроизведение
- Файл: `dayz-devaliada/src/mods/OneShotDevaliada/4_World/OSD_QuestModule.c:421` и `:440`
  (метод `SyncUnloadTick`)

```c
void SyncUnloadTick()
{
	foreach (string pid, OSD_PlayerData pd : m_Players)   // строка ~421 — первое объявление
	{
		foreach (string iid, OSD_QuestInstance inst : pd.m_Instances) { ... }
	}
	...
	foreach (string pid, OSD_PlayerData pd : m_Players)   // строка ~440 — ДУБЛЬ pid/pd
	{
		if (!found && pd.m_ToUnload) { ... }
	}
}
```

`pid` и `pd` объявлены дважды в одном методе → `Multiple declaration of variable 'pd'`.

## Заметки
- Это вторая подряд рантайм-only готча, которую LSP пропускает (первая — «undefined field»,
  см. `2026-12-16-undefined-field-not-caught.md`).
- AddonBuilder также это не ловит — только рантайм-компилятор скрипта на старте сервера.
- Правило для LSP: «duplicate declaration» по локальным/`foreach`/`for`-переменным в скоупе
  метода (method-scoped), а не блока.
