# Сборка Egoist Relay 1.4.6

Проверенный выпуск рассчитан на Windows x64 начиная с Windows 10 1903. Для сборки из текущей ветки используйте Node.js 24.15 или новее в ветке 24.x, npm 11, Rust 1.97 MSVC, Windows SDK, NSIS и WebView2. Минимальную версию Node.js для 24.x задаёт `node-gyp` 13.2. Версии зависимостей зафиксированы в lock-файлах.

1. Выполните npm ci в корне репозитория.
2. Скопируйте .env.example в .env и задайте собственные TELEGRAM_API_ID и TELEGRAM_API_HASH. Получите их на https://my.telegram.org. Локальная .env исключена из Git. TEST_SESSION в production запрещён.
3. Подготовьте точные публичные runtime файлы из scripts/release-runtime-manifest.json: Node, media tools, whisper.cpp DLL и модели. В ветке присутствуют JS/PowerShell research helper и notices; executables/models не публикуются в Git. Каждая зависимость проверяется по размеру и SHA256.
4. Если имеется отдельно проверенный runtime archive, задайте RELAY_PUBLIC_RUNTIME_URL и RELAY_PUBLIC_RUNTIME_SHA256 и выполните node scripts/release-fetch-runtime.mjs. Репозиторий не содержит произвольной ссылки на непроверенный архив.
5. Выполните npm run release:preflight, npm run release:test, npm test, npm run check и cargo test --locked --manifest-path tauri/Cargo.toml.
6. Соберите npm run tauri:build -- --ci --no-sign -- --locked. Автоматическое обновление отключено до подписанного update channel.

Чистая независимая сборка на новом устройстве этим source publication не заявляется: требуется exact runtime и собственные credentials. Последняя локальная сборка 1.4.6 была собрана и прошла изолированный smoke.

## Social MCP

Компонент scripts/integrations/egoist-social-mcp использует Node.js 24 и встроенные Node libraries. Запуск: node src/research/mcp.mjs в каталоге компонента. Проверьте README.md и BRIDGE-CONTRACT.md компонента. Подключение использует собственный установленный Relay и локальные приватные state directories; пользовательские сессии создаются пользователем на его устройстве.

## Сторонние бинарные зависимости

Existing release-source gate отмечает незавершённые corresponding source для exact FFmpeg build/dependencies и source archives сторонних npm/Cargo/standalone dependencies. Поэтому эта публикация распространяет проектные исходники и notices, а не устанавливаемый бинарный пакет. Пропускать этот gate при выпуске бинарников нельзя; точный статус дан в THIRD-PARTY.md.
