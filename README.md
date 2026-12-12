# EEWParser-Rust

気象庁の緊急地震速報（EEW）をオフラインで解析する Rust ライブラリと CLI です。JMA XML とコード電文（Telegram）のどちらも `EewInformation` として返します。電文の取得、通知、配信は呼び出し元で行います。

| 入力 | 対応する情報 |
| --- | --- |
| JMA XML | VXSE42（配信試験）、VXSE43（警報）、VXSE44（予報）、VXSE45（地震動予報）、VXSE47（リアルタイム震度） |
| コード電文 | 35、36、37、38、39、47、48、61 の分割されていない電文（`C11`） |

XML の `InfoKindVersion` は `1.0_0`、`1.1_0`、`1.2_0` に対応します。入力は UTF-8 の論理電文 1 件です。WMO ヘッダーや STX などの通信フレームの除去、文字コード変換、分割電文の再構成は事前に行ってください。

## 3.0.0 への移行

最低サポート Rust バージョン（MSRV）は 1.100 です（Edition 2024）。依存先のバージョン指定を `EEWParser-Rust = "3"` に更新してください。ライブラリ名は引き続き `eew_parser` です。CLI の引数と JSON の構造に変更はありません。

`EventState::latest_message_time` の型を `Option<DateTime<FixedOffset>>` から `Option<time::OffsetDateTime>` に変更しました。型名を明記する場合は `time = { version = "0.3.55", default-features = false }` も依存関係に追加します。型推論を使う場合は追加不要です。

| 2.x の時刻操作 | 3.x の時刻操作 |
| --- | --- |
| `t.timestamp()` | `t.unix_timestamp()` |
| `t.timestamp_millis()` | `t.unix_timestamp_nanos().div_euclid(1_000_000)`（戻り値は `i128`） |
| `t.offset().local_minus_utc()` | `t.offset().whole_seconds()` |
| `t.with_timezone(&offset)` | `t.checked_to_offset(offset)`（`time::UtcOffset` を渡し、範囲外の `None` を処理） |

`EventDecision` を網羅的に `match` している場合は `InvalidTimestamp` を追加してください。外部 JSON などで管理部の時刻や送信時刻が不正な場合に返します。該当する報は配信せず、追跡状態も更新しません。

## CLI

リポジトリのルートで実行できます。

```sh
cargo build --locked --release
cargo run -- --help
cargo run -- -p data.txt
cargo run -- --input-format xml -p tests/fixtures/official/noto-first.xml
cargo run -- -s < tests/fixtures/observed/cancellation.telegram
```

`-p` の既定値は `./data.txt` です。`-s` は標準入力を読み、`-p` と併用できません。`--input-format` は `auto`（既定）、`xml`、`telegram` から選びます。指定した形式と入力が異なる場合はエラーになります。

成功時は標準出力に JSON を 1 行出力します。エラーは標準エラー出力に書き、終了コード 1 を返します。取消報も同じ JSON 形式です。旧オプション `--emit-control-events` は既存スクリプト向けに受け付けますが、出力は変わりません。

## Rust API

```rust
use eew_parser::{EewError, EventDecision, EventTracker, parse_auto};

fn receive(tracker: &mut EventTracker, bytes: &[u8]) -> Result<EventDecision, EewError> {
    let info = parse_auto(bytes)?;
    Ok(tracker.observe(&info))
}
```

`parse_auto` は先頭の BOM と空白を除いた最初の文字が `<` なら XML と判定します。形式が分かっている場合は `parse_xml` または `parse_telegram` を使用できます。解析自体は状態を持ちません。

### 値と時刻の読み方

- `source.raw` は XML では入力全体、コード電文では先頭の BOM と空白を除いた最初の文字から最初の `=` までを保持します。`9999` は符号部の終端です。その後に続く解説文は `body.text` に入ります。
- 省略された項目と、値が明示的に不明な数量（`value: null`）を区別します。震度範囲の `to: "over"` は下限以上を意味します。100 gal 検知時の時刻は検知時刻であり、震源時刻を補いません。
- XML の日時は明示されたオフセットと小数秒を含む文字列のまま出力します。日付と時刻の区切りは `T`、時差は `Z` または ±14:00 以内です。`24:00:00` は翌日 0 時として扱い、秒の値が 60 の日時は受け付けません。
- コード電文の 12 桁の日時は日本標準時（UTC+09:00）の 2000～2099 年として解釈します。XML からの変換では日本標準時に直してから年を判定し、秒未満の値が残る時刻は切り捨てずエラーにします。
- `message_time()` は XML の発表時刻（`ReportDateTime`）またはコード電文の送信時刻を返します。コード 61 だけでは元の予報パターンを特定できないため、地震の時刻は `source.telegram.eventTime` に原符号を保持します。
- PLUM 法の地域別時刻は、その震度を初めて予測した時刻です。XML では `isPlum` が真の地域の `arrivalTime`、コード電文では `plumPredictionTimeOfDay` に入ります。通常の到達予想時刻は `arrivalTime` または `arrivalTimeOfDay` です。時分秒だけの電文に日付は補いません。
- リアルタイム震度は工学的基盤面の値です。計測震度 `K` が省略されても観測点を保持し、階級から数値を逆算しません。

### イベントの追跡

| 判定 | 意味 |
| --- | --- |
| `is_last_info()` | その情報系列の最終報または取消報 |
| `is_canceled()` | 取消報。直前の震源や予測値は引き継ぎません |
| `is_final()` | 元の電文に明示された最終報の印。変換済み JSON の `isLastInfo` だけでは判定しません |
| `is_warning()` | 警報の有無。対象外または判定不能の場合は `None` |

**最終報の後でも取消報が届くことがあります。** 例えば第 42 報が最終報で、その後に第 37 報の取消が届く場合です。`EventTracker` は通常報と取消報の番号を別々に記録します。警報に含まれる予報の最終報表示は、警報系列を終了させません。

追跡キーはイベント ID、情報の種類、運用区分（通常・訓練・試験など）です。VXSE44、VXSE45、コード電文の予報は別々に追跡します。コード電文の取消を特定の XML 系列に適用するには、配信元との対応を確認してください。

3.0 では同じ系列の XML について、直前の報より `Control/DateTime` が新しければ、情報番号が同じか小さくても再発表を受け付けます。時刻が同じ通常報は情報番号で区別します。コード電文の送信時刻にこの再発表規則は適用しません。訂正で番号を引き下げるには、直前の報より新しい管理部の時刻または送信時刻が必要です。`ReportDateTime` からは推定しません。

`latest_message_time` は元のオフセットを保持し、精度はナノ秒です。追跡時にはオフセットを考慮して同一時点かを判定し、小数秒の 10 桁目以降も比較します。時刻を省略した外部 JSON を受け付けても、直前の既知の時刻は保持します。

追跡状態はメモリ上に残り、自動失効しません。長時間稼働するアプリケーションでは保存期間を決めて `remove` または `clear` を呼んでください。次の例はファイルを順に読み、重複などを除いて JSON を出力します。実際の通知には運用区分の確認も必要です。

```sh
cargo run --example realtime_integration -- \
  tests/fixtures/official/cancel-first.xml \
  tests/fixtures/official/cancel-last.xml
```

## 旧電文と形式変換

- 通常のコード電文解析は現行の NCN 規約を使用します。旧規約と確認できる場合に限り、`parse_telegram_with_convention` に `NcnConvention::Legacy2013` を指定すると、訂正に関する NCN 6・7・8 を解釈できます。従来の表示用モデルは `decode_telegram_legacy` で取得できます。
- コード電文の名称補完には JMA の 2026-11-04 コード表と、一部の廃止観測点の確認済み旧名称を使用します。`source.codeTableVersion` は基表の版です。発行当時の名称や現在の運用状況を保証しません。XML は記載された名称を優先します。
- `encode_xml_as_telegram` は表現できる VXSE43・44・45 の発表をコード電文に変換します。長周期地震動階級、地域のグループ、自由文などは失われます。警報地域の追加理由は最大予測震度の変化理由から推定しません。XML の取消・訂正・遅延、分割が必要な長さ、表現できない精度などはエラーになります。

## 入力の制限

バイト列 API は渡された全体のサイズと UTF-8 を検査します。上限は 16 MiB です。`input::read_stream` と CLI は XML を EOF まで、コード電文を最初の `=` まで読みます。同じ読み取りバッファに入った後続データも消費するため、連続する電文は呼び出し前に切り分けてください。

解析時の資源上限は下表のとおりです。これらは電文仕様とは別の制約です。

| 対象 | 上限 |
| --- | --- |
| コード電文の符号部 | 65,536 トークン |
| XML の日時、追跡に使う時刻 | 1 件 64 バイト（系列ごとに保持する小数秒の長さを制限） |
| XML の入れ子、DOM ノード数 | 128 階層、250,000 ノード |
| XML 全体の `<` と `=` の合計 | 250,000 個（コメントや文字データも含む） |
| XML の属性、名前空間宣言 | 1 タグ 256 属性、文書全体 1,024 宣言 |
| 発表官署・固定付加文の空白区切りリスト | 各 4,096 項目 |
| 地域ごとに展開する警報種別の文字列 | 合計 16 MiB |

DTD と外部実体は許可しません。完全な XSD 検証は行わず、実際の配信例にある要素順序の違いは許容します。解釈に必要な単一要素の重複、必須情報の欠落、既知の値の矛盾はエラーにします。未知の拡張要素は `source.raw` で確認できます。

## 開発と検証

[CI](.github/workflows/ci.yml) では Rust 1.100.0 と最新の安定版（`stable`）の両方で以下の検証を行います。ローカルでツールチェーンを指定するには、各コマンドの `cargo` を `cargo +1.100.0` または `cargo +stable` に置き換えてください。

```sh
cargo fmt --all -- --check
cargo build --locked --all-targets --all-features
cargo test --locked --all-targets --all-features
cargo test --locked --doc --all-features
cargo clippy --locked --all-targets --all-features -- -D warnings
```

依存関係の監査には [cargo-audit](https://rustsec.org/) を使い、`cargo audit --deny warnings` を実行します。依存関係を取得済みなら Cargo の各ビルド・テストに `--offline` を指定できます。[テストデータの出典と検証範囲](tests/fixtures/README.md)には、公開例、記録された電文、合成データの区別を記載しています。`cargo bench --locked --bench latency` で各処理の所要時間をナノ秒単位で計測できます。

## 参考資料

- [気象庁防災情報 XML フォーマット 技術資料](https://xml.kishou.go.jp/tec_material.html)（共通部、地震火山編 II.21、コード表、サンプル）
- [気象庁防災情報 XML フォーマット 運用指針](https://xml.kishou.go.jp/jmaxml_guide_20130412.pdf#page=9)（2.1.3 有効・最新電文の判断）
- [気象庁 配信資料に関する仕様 No. 40202](https://www.data.jma.go.jp/suishin/shiyou/pdf/no40202)（コード電文）
- [気象庁 計測震度の算出方法](https://www.jma.go.jp/jma/kishou/know/jishin/kyoshin/kaisetsu/calc_sindo.html)
- [DMDATA 緊急地震速報 eew-information](https://dmdata.jp/docs/reference/conversion/json/schema/eew-information/)
