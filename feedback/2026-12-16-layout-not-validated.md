# LSP не валидирует `.layout`-файлы (только `.c`)

- **Дата**: 2026-12-16
- **Источник**: атом 3 реврайта квестов (dayz-dev), `OneShotDevaliada` (админ-меню)
- **Команда LSP**: `diagnostics`
- **Severity**: improvement

## Симптом
`diagnostics` обрабатывает только `.c`/`.cpp`. Ошибка в `.layout` (несбалансированные скобки,
опечатка в имени widget-класса, битый атрибут) не ловится — проявляется только в рантайме
при `CreateWidgets` (кривой UI / падение).

## Ожидание
Хотя бы лёгкий парсинг-чек `.layout`: парность `{ }`, известные widget-классы
(`TextWidgetClass`/`ButtonWidgetClass`/`CheckBoxWidgetClass`/`ScrollWidgetClass`/…), незакрытый блок.

## Минимальное воспроизведение
- Файл: `dayz-devaliada/src/mods/OneShotDevaliada/5_Mission/GUI/OSD_QuestAdminMenu.layout`
- Пример ошибки, которую хотелось бы видеть на диагностике: убрать одну `}` → рантайм-крах вместо
  предупреждения на этапе правки.

## Заметки
Пожелание (настойчивое): валидация .layout (widget-классы, парные скобки, style-имена) сэкономила бы кучу циклов — опечатка в .layout/.styles проявляется только в рантайме.


## Статус после ответа LSP-разработчика (index.md)
- Реализована валидация `.layout` (`src/layout.rs`) и ассоциация `.layout` в VS Code extension.
- Проверяются: скобки/кавычки, один root, `*WidgetClass`, атрибуты/флаги/цвета/enum,
  негативный `size`, multi-word attr без кавычек, дубли имён, `style` по `.styles`,
  `Margin`/`Padding`, `"exact text size"` без `"exact text" 1`, `ScriptParamsClass`.
- `lsp_query.py diagnostics <file.layout>` работает; проверено на OSD layout'ах
  (0 errors) и на временном битом layout (ловит ошибки).
