# Sumimask

[English](README.md) · [ダウンロード](https://github.com/byteflare-co/sumimask/releases) · [エージェント用スキル](.agents/skills/sumimask/SKILL.md)

文字列やファイルに含まれる個人情報を手元で伏せ字にします。コマンド、Python、TypeScript（Node.js）、エージェント用スキルで同じ Rust の処理を使います。処理時に外部サービスへデータを送信しません。

```console
$ printf '氏名：見本 太郎\n連絡先：demo@example.org、090-1234-5678\n' | sumimask
氏名：[NAME]
連絡先：[EMAIL]、[PHONE]
```

**外部に共有する前に、必ず出力を目で確認してください。** ルールと文字認識には見落としや誤検出があります。検出がゼロでも匿名性は保証されません。文書や画像からは読み取った文字だけを出力します。原本はそのまま残ります。

## インストール

[リリース](https://github.com/byteflare-co/sumimask/releases) から環境に合うファイルを取得し、チェックサムを照合してください。コマンドは展開した `sumimask` をパスの通ったディレクトリに置きます。安定版 Rust があればソースからもインストールできます。

```sh
cargo install --locked --git https://github.com/byteflare-co/sumimask --tag v0.1.0 sumimask
sumimask --version
```

Python 3.11 以降ではリリースの対応する wheel を pip でインストールすると、コマンドも使えます。Rust があれば `python -m pip install "git+https://github.com/byteflare-co/sumimask.git@v0.1.0"` でも導入できます。

PDF には Poppler、画像やスキャンの文字認識には Tesseract と言語データが必要です。macOS と Linux で利用できます。

```sh
# macOS
brew install poppler tesseract tesseract-lang
# Debian / Ubuntu
sudo apt-get install poppler-utils tesseract-ocr tesseract-ocr-eng tesseract-ocr-jpn
```

## 用途別の例

```sh
# 顧客一覧。独自の列も伏せ、新しいファイルに保存する
sumimask customers.csv --field 会員番号 --report -o masked.csv

# ログ。手元の辞書にある人名や固有語も伏せる
sumimask --format jsonl --terms-file terms.txt -o masked.jsonl < events.ndjson

# 日本語と英語が混在する PDF を画像部分も含めて文字認識する
sumimask scans.pdf --ocr-all --lang jpn+eng -o review.txt

# 本文を表示せずに検査する
sumimask --check --report exported.json
```

- `-o` は新規ファイル専用です。既存のファイルがあると停止します。省略すると処理後の本文を標準出力へ書きます。
- `--report` は分類別の件数と出力形式、注意事項を標準エラーに出します。`--json` は処理後の本文も含むので、本文をログに残したくない場合は避けてください。
- `--check` は本文を出しません。終了コードは検出なしが 0、検出ありが 1、処理エラーが 2 です。通常のマスク処理は成功時に 0 を返します。
- `--terms-file` は UTF-8 で1行に1語の辞書を読みます。`--field` は複数指定できます。文字コードは既定で UTF-8 です。`--encoding shift_jis`、`utf-16le`、`utf-16be` も指定できます。

## 対応範囲

| 入力 | 出力と注意点 |
| --- | --- |
| 文字列・標準入力・テキスト・ログ・Markdown・字幕テキスト | 元の文中で検出箇所を置換 |
| CSV・TSV | 先頭行を見出しとして判定し、同じ区切りで出力 |
| JSON・JSONL・NDJSON | キー、数値、配列、入れ子を処理。キーの重複や置換後の衝突はエラー |
| YAML・TOML | JSON に変換。コメントは残らず、YAML の別名やマージは対象外 |
| HTML・XML・EML | 本文のテキストを抽出。属性値、メールの件名、ヘッダー、添付は除外 |
| DOCX・XLSX・PPTX・ODT・ODS・ODP | 本文・表・スライドをテキスト化。数式セル、埋め込み画像や発表者ノートなどは省略 |
| PDF | 文字のないページは文字認識。文字があるページ内の画像も読むには `--ocr-all` を指定 |
| PNG・JPEG・TIFF・BMP・WebP | 文字認識したテキストのみ。顔や署名、バーコードは検出しません |

メール、電話、郵便番号、マイナンバー形式の12桁の数字、カード番号候補、IP・MAC アドレスなどを検出します。氏名・住所・生年月日は、ラベル、敬称、列名などの手掛かりに依存します。長い数値は日時や管理番号も含めて伏せることがあります。音声・動画、旧形式の Office、暗号化 PDF、一般の圧縮ファイルには対応しません。

## Python

```python
from sumimask import mask_text, mask_file

assert mask_text("連絡先：demo@example.org") == "連絡先：[EMAIL]"
result = mask_file("customers.csv", fields=["会員番号"], terms=["見本 太郎"])
print(result.counts)
```

`mask_bytes(data, "csv")` でメモリ上のデータも処理できます。`mask_file` と `mask_bytes` の結果には `text`、`format`、`counts`、`warnings` が含まれます。

## TypeScript

Node.js 20 以降とインストール済みのコマンドを使います。

```sh
npm install https://github.com/byteflare-co/sumimask/releases/download/v0.1.0/byteflare-co-sumimask-0.1.0.tgz
```

```ts
import { maskText, maskFile } from "@byteflare-co/sumimask";

const text = await maskText("電話は090-1234-5678です");
const result = await maskFile("customers.csv", { fields: ["会員番号"] });
```

## エージェントから使う

コマンドの導入後、[スキルのフォルダ](.agents/skills/sumimask) をエージェントのスキル置き場にコピーします。Codex では `~/.codex/skills/sumimask/SKILL.md` の位置に置きます。依頼例は次のとおりです。

> $sumimask で contacts.csv の個人情報と会員番号を伏せて review.csv に保存して。原文も処理後の本文も表示せず、件数だけ報告して。

入力ファイルは最大 32 MiB、本文は 4 MiB、出力本文は 16 MiB、PDF は 32 ページ、画像は 1,200 万画素までです。出所を信頼できないファイルは、通信と資源を制限した隔離環境で処理してください。[詳しい仕様](README.md#rules-and-limits)と[安全上の注意](SECURITY.md)も参照してください。

[MIT ライセンス](LICENSE)
