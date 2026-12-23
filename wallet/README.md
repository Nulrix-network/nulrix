# Nulrix Wallet v0.2.2 (`NLRX` / `tNLRX`)

Экспериментальный Chrome MV3 кошелёк для Nulrix V7 (ZIP-248 / Nu8, `0x42e13092`). **Только новый тестовый сид и тестовые средства (`tNLRX`).** Не предназначен для хранения реальных средств и не проходил независимый аудит. Поддерживает прозрачные переводы, Shield (`t -> z`), Private (`z -> z`) и Unshield (`z -> t`). Memo для щитированного получателя — до 512 байт UTF-8. TEX — альтернативная кодировка того же P2PKH-получателя, а не отдельный баланс.

## Модель доверия кошелька

- **Privacy:** Private keys remain in the wallet; Halo 2 proofs are generated locally in the browser and broadcast with the transaction.
- **Created on your device:** keys and 24-word seed stay inside local browser WASM/storage; Halo 2 proofs are generated locally in browser WASM.
- **Signed where you review it:** transfers and Testnet-0 claims are signed locally after you check recipient and fee.
- **Relayed, not held:** the gateway only serves compact chain data and broadcasts signed bytes.

## Установка в Chrome

1. Требуется Chrome 116 или новее. Скачайте патч-релиз `nulrix-wallet-chrome-v0.2.2.zip` из [https://github.com/Nulrix-network/nulrix/releases/tag/wallet-v0.2.2](https://github.com/Nulrix-network/nulrix/releases/tag/wallet-v0.2.2), проверьте подпись `SHA256SUMS.sig` по [`RELEASE_SIGNERS`](../RELEASE_SIGNERS) (`SHA256:8x+ff3ULJkwSvSgXhcqbWCKU8MX5UGCJdF19Fys1wV8`):
   ```sh
   ssh-keygen -Y verify -f RELEASE_SIGNERS -I release@nulrix.org -n file -s SHA256SUMS.sig < SHA256SUMS
   sha256sum -c SHA256SUMS
   ```
   и распакуйте архив в отдельную папку. Корневой файл в ней — `manifest.json`.
2. Откройте `chrome://extensions` и включите **Режим разработчика**.
3. Нажмите **Загрузить распакованное расширение**, выберите эту папку и откройте **Nulrix Wallet**. По умолчанию для Testnet-0 используется шлюз `https://testnet.nulrix.org` (либо укажите URL своего локального шлюза).

### Option A: Быстрая проверка через AI-агента

Если используете AI-агента, попросите его проверить подпись `SHA256SUMS.sig` через `ssh-keygen -Y verify -f RELEASE_SIGNERS -I release@nulrix.org -n file -s SHA256SUMS.sig < SHA256SUMS` и `sha256sum -c SHA256SUMS`, проверить `https://testnet.nulrix.org/v1/build`, прогнать `node --test wallet/chrome-ext/tests/*.test.mjs` и `node wallet/scripts/verify-claim.mjs` офлайн до загрузки расширения.

Кошелёк использует BIP-39 (24 слова, английские, без дополнительной BIP-39 passphrase), BIP-44 и канонический ZIP-248 V7 из `zcash_primitives`. Пароль защищает только локальное хранилище; резервная копия — сами 24 слова. Хранилище шифруется Web Crypto PBKDF2 SHA-256 (600 000 итераций) и AES-256-GCM. В сеть идут публичные адреса и уже подписанный перевод, а не сид или приватные ключи. При разблокировке секрет доступен в памяти процесса браузера; блокировка не гарантирует физического стирания всех копий из JS/WASM. Шлюз видит адреса, историю и IP; его данные, включая состояние цепи и UTXO, не являются доказательствами для лёгкого клиента. Используйте доверенный шлюз и HTTPS вне loopback.

## Ironwood: адреса, сканирование и отправка

- Ironwood использует ZIP-32 из той же мнемоники, с coin type `1` на Testnet-0 и Regtest, `133` на Mainnet. Индекс кошелька — номер ZIP-32 аккаунта. Новые адреса содержат только один ресивер: `unified::Receiver::Orchard([u8; 43])` в ZIP-316 R0 Unified Address (`utest1...`/`u1...`). `zcash_address 0.15.0` не определяет `Receiver::Ironwood`. Nulrix использует этот тип ресивера для Ironwood, а не для отключённого консенсусом Orchard. Такую строку нельзя считать инструкцией для отправки в другую цепочку; Regtest и Testnet-0 разделяют формат адреса, но не историю.
- При разблокировке v0.1 Ironwood-адрес выводится из исходных 24 слов; повторный импорт не нужен. Щитированное состояние хранится зашифрованным. Пробная расшифровка делается локально по обоим IVK из FVK (`External`, `Internal`); FVK также позволяет узнавать собственные потраченные заметки по nullifier. Ключ просмотра раскрывает приватную историю — не публикуйте его. Шлюзу уходят запросы диапазонов высот без адресов или ключей. Запрос UTXO для Shield раскрывает только прозрачный адрес, а сеть всё равно видит прозрачные стороны `t -> z` и `z -> t`.
- `GET /v1/ironwood/blocks?from=H&limit=N` возвращает от 1 до 200 блоков с цепочкой хешей и только необходимыми для сканирования полями действий. Пустой блок сохраняет заголовок. Кэш шлюза ограничен 1024 блоками и 64 MiB; попадание проверяется относительно хеша канонической цепи. `GET /v1/ironwood/treestate/{height}` даёт размер и корень дерева в порядке байт `z_gettreestate`. Расхождение хеша требует пересканирования; сверка с тем же шлюзом не заменяет независимую верификацию цепи.
- ZIP-317: `1000 x max(2, max(t_inputs,t_outputs) + ironwood_actions)` для P2PKH/TEX, с минимумом 2 действия у непустого Ironwood-бандла. При Shield прозрачная сдача меньше 1 000 zat добавляется к комиссии; щитированная сдача выводится на внутренний адрес. Максимум 32 щитированные заметки на один перевод; большой раздробленный баланс может потребовать нескольких отправок.
- Halo 2 работает в локальном Web Worker из offscreen-документа. Закрытие popup не прерывает принятый прув или broadcast; закрытие всего браузера, отключение или обновление расширения может их прервать. При неподтверждённой отправке проверьте txid в узле, прежде чем повторять. Ключ траты не записывается в журнал или `chrome.storage`; зашифрованный vault остаётся единственной постоянной копией сида.

Прямые зависимости ядра для Ironwood: `orchard 0.17.0`, `zcash_note_encryption 0.5.1`, `incrementalmerkletree 0.9.2`, `zip32 0.3.0`. Используются уже закреплённые `zcash_address 0.15.0` и `zcash_primitives 0.32.0`, без `multicore` на wasm32. Для Ironwood V7 применяется PostNu6_3-ключ Halo 2, кэшируемый в WASM через `OnceLock` библиотеки `zcash_primitives`.

## Testnet-0 Reward Claim

В **Settings -> Testnet-0 Reward Claim** разблокируйте именно кошелёк Testnet-0, выберите нужный индекс, вставьте адрес получателя из **отдельного кошелька Mainnet с новым сидом** (`t1...`, `tex1...` или Ironwood-only `u1...`) и SHA-256 опубликованного `testnet0_rewards_snapshot.json` из проверенного `SHA256SUMS`. Не импортируйте тестовые 24 слова для реальных средств: они могли быть раскрыты в тестовой среде. В расширение для квитка вставляется только адрес Mainnet, не его сид.

Подпись создаётся локально ключом `tm...`. Каноническое сообщение — четыре строки UTF-8 в указанном порядке, разделённые LF, без хвостового перевода строки: `Nulrix-Testnet0-Claim-v1`, `testnet_address:<tm...>`, `mainnet_address:<адрес>`, `snapshot_sha256:<64 lowercase hex>`. Квиток публично связывает два адреса; не помещайте в него секреты. После сборки проверить подпись офлайн можно из `wallet/`: `node scripts/verify-claim.mjs receipt.json` (или передать JSON через stdin). Проверка подписи не подтверждает участие в снимке, право на выплату, владение адресом Mainnet или независимость сидов — это отдельные проверки.

## Сборка и проверка

Из `wallet/`:

```bash
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.114 --locked
./scripts/build-extension.sh
cargo build --offline --locked -p tensorcash-wallet-api --release
cargo test --offline --locked --workspace
node --test chrome-ext/tests/*.test.mjs
python3 scripts/package-extension.py  # nulrix-wallet-chrome-v0.2.2.zip и .sha256 в wallet/dist/
```

Для WASM нужен `clang`. Сборка не требует Node-пакетов, CDN или npm-бандлера. `node scripts/wasm-e2e.mjs smoke` проверяет именно локальный WASM из расширения. `python3 scripts/regtest-e2e.py --out /tmp/tensorcash-wallet-e2e` использует проверенный RC3 `zebrad`, отдельное временное состояние, локальные порты 38632/38633/18680 и уже собранную утилиту `tensorcash_regtest_tx` для обычного CPU-майнинга Regtest; тест не использует GPU. После 102 блоков он меняет получателя награды только в изолированном стенде, чтобы проверить точные дельты баланса A. Не используйте тестовые мнемоники из скрипта где-либо ещё.

Пример локального запуска шлюза (укажите адрес своего локального узла):

```bash
./target/release/tensorcash-wallet-api --bind 127.0.0.1:18080 \
  --node-rpc 127.0.0.1:28232 --network testnet0 --cors-origin '*' --rate-limit-rpm 1200
```

Аттестация сборки живого шлюза доступна на `GET /v1/build` (например, `https://testnet.nulrix.org/v1/build`), а ончейн-каталог пулов — на `GET /v1/pools`. На Regtest выберите `--network regtest` и его собственный RPC. Для развёртывания ограничьте CORS origin и оставьте upstream RPC на loopback. Шлюз не заменяет аутентификацию на внешней инфраструктуре и не проксирует произвольные методы. Для прозрачных переводов MAX подбирает до 512 UTXO в одном переводе; крупный раздробленный баланс потребует нескольких переводов.

## Изолированная сквозная проверка Ironwood

```bash
python3 scripts/regtest-e2e.py --ironwood --out /tmp/tensorcash-ironwood-e2e
```

Используются только loopback `38732/38733/18780`, отдельная временная база `zebrad` и CPU-майнинг `TENSORCASH_REGTEST_TINY=1`. Harness загружает собранный `.wasm` расширения в одном Node.js-процессе: прогрев, затем Shield/Private/Unshield на высотах 103/104/105; проверяются принятые реальные доказательства, комиссии, балансы, memo, nullifier и совпадение всех трёх корней. Для отдельной проверки Chrome/MV3 задайте `TCW_PLAYWRIGHT_MODULE` (путь к установленному `playwright-core/index.mjs` для dev-теста) и при необходимости `TCW_CHROMIUM_BINARY`. Тест открывает временный профиль и закрывает страницу popup при статусе `proving`. Playwright не входит в расширение. На headless-хосте со сторонним X11 используйте `env -u DISPLAY -u DBUS_SESSION_BUS_ADDRESS`.

Замер на тестовом хосте (`test machine`), CPU-only, WASM 3 268 670 байт: Chromium 147.0.7727.15 — холодный `ProvingKey::build` **13,26 с**, тёплые Shield / Private / Unshield **32,19 / 32,23 / 32,23 с**. Все три отправки дошли до узла после закрытия popup при статусе `proving`. Контрольный прогон Node.js v24.22.1 — холодный ключ **12,99 с**, тёплые прувы **30,98 / 30,89 / 30,86 с**, пиковый RSS процесса **213 632 KiB** (~209 MiB). На более слабом CPU операции могут занять заметно дольше.

Квитанции прогонов: [`Node WASM`](scripts/regtest-v0.2-node-receipt.json) и [`Chromium MV3`](scripts/regtest-v0.2-chromium-receipt.json).
