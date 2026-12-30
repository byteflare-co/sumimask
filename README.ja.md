# Sumimask

[English](README.md) · [ダウンロード](https://github.com/byteflare-co/sumimask/releases) · [エージェント用スキル](.agents/skills/sumimask/SKILL.md)

文字列やファイルに含まれる個人情報を手元で伏せ字にします。コマンド、Python、TypeScript（Node.js）、エージェント用スキルで同じ Rust の処理を使います。処理時に外部サービスへデータを送信しません。

```console
$ printf '氏名：見本 太郎\n連絡先：demo@example.org、090-1234-5678\n' | sumimask
氏名：[NAME]
連絡先：[EMAIL]、[PHONE]
```

**外部に共有する前に、必ず出力を目で確認してください。** ルールと文字認識には見落としや誤検出があります。検出がゼロでも匿名性は保証されません。画像と PDF は `--redact` で黒塗りしたファイルを作れます。原本には元の情報が残ります。

[検出仕様と日本の個人情報保護法との関係](PII.ja.md) で、項目別の対象範囲と限界を確認できます。厳格モードでも、法令上の仮名加工情報・匿名加工情報の要件を満たすかは判定しません。

## インストール

[リリース](https://github.com/byteflare-co/sumimask/releases) から環境に合うファイルを取得し、チェックサムを照合してください。コマンドは展開した `sumimask` をパスの通ったディレクトリに置きます。安定版 Rust があればソースからもインストールできます。

```sh
cargo install --locked --git https://github.com/byteflare-co/sumimask --tag v0.3.0 sumimask
sumimask --version
```

Python 3.11 以降ではリリースの対応する wheel を pip でインストールすると、コマンドも使えます。Rust があれば `python -m pip install "git+https://github.com/byteflare-co/sumimask.git@v0.3.0"` でも導入できます。

PDF には Poppler、画像やスキャンの文字認識には Tesseract と言語データが必要です。macOS と Linux で利用できます。

```sh
# macOS
brew install poppler tesseract tesseract-lang
# Debian / Ubuntu
sudo apt-get install poppler-utils tesseract-ocr tesseract-ocr-eng tesseract-ocr-jpn
```

## 処理モード

| 目的 | コマンド |
| --- | --- |
| 画像で検出した文字を黒塗りする | `sumimask --redact --lang jpn+eng --report -o share.png input.jpg` |
| PDF で検出した行を丸ごと黒塗りする | `sumimask --redact --whole-line --lang jpn+eng -o share.pdf input.pdf` |
| 伏せ字にしたテキストを抽出する | `sumimask --ocr-all --lang jpn+eng -o review.txt input.pdf` |
| 本文を出さず検査する | `sumimask --check --report --ocr-all --lang jpn+eng share.pdf` |

どのモードでも `--strict` を加えると、URL、SNS のアカウント、5 桁以上の数字、英数字の識別子候補、ラベル付きの短い暗証番号、敬称付きの氏名などを広めに伏せます。一般のリンクや数字も対象になるため、用途に応じて選んでください。

**黒塗りの仕様**　画像の向きを補正し、透過部分を白背景に合成して、新規の PNG に保存します。PDF は各ページの表示範囲を長辺約 2,400 ピクセルで描画し、元の文字の座標と文字認識の両方を使います。検出した語の画素を黒で塗り、新しい画像だけの PDF に組み直します。元の文字層、リンク、フォーム、署名情報、添付、画像のメタデータは引き継ぎません。用紙の実寸が変わる場合があります。黒塗りには全ページで Tesseract を使います。

単語の一部だけが一致した場合も、その語全体を塗ります。`--whole-line` は文字認識上の行全体を塗ります。件数は黒塗り領域の目安です。検出ゼロでも警告付きで保存するため、目視確認が必要です。顔、署名の画像、QR コード、手書き、小さな文字、文脈のない氏名などは残ることがあります。白紙を含め、元の文字も認識結果も得られないページがあると処理全体が失敗します。黒塗り出力の上限は 64 MiB です。縦横の差が描画時の丸めで区別できないほぼ正方形のページでは、安全のため停止する場合があります。

## 日本の個人情報保護法を参考にした確認

`--policy jp-appi` は `--strict` の範囲に加え、旅券番号・既往歴などの項目の値を伏せます。報告の `counts` は置換や黒塗りの件数、`review` は生体情報・他の資料との照合・要配慮情報について人が確認する理由です。たとえば「部屋番号：302」は確認理由 `LINKAGE` が付き、値が残ります。番号も伏せる場合は `--field 部屋番号` を指定します。[対応表と出力例](PII.ja.md) を参照してください。

```sh
sumimask --policy jp-appi --check --report -- input.txt
sumimask --policy jp-appi --redact --field 部屋番号 --report -o share.pdf -- input.pdf
```

画像・PDF では日本語の文字認識データが必要です。既定は `jpn+eng` で、日本語を省いた言語指定にも `jpn` を加えます。PDF は抽出・検査でも全ページを文字認識します。未指定時の既定は従来どおりです。

Python の `mask_file("input.csv", policy="jp-appi")`、TypeScript の `await maskFile("input.csv", { policy: "jp-appi" })` からも `result.review` を取得できます。Python では設定した場合だけ、結果が `PolicyMaskResult` または `PolicyRedactionReport` になり、`policy` と `review` が加わります。文字列だけを返す関数では確認理由を取得できません。文字列を検査するときは UTF-8 に変換し、形式を `txt` にして `mask_bytes` または `maskBytes` を使います。

## 用途別の例

```sh
# 顧客一覧。独自の列も伏せ、新しいファイルに保存する
sumimask customers.csv --field 会員番号 --report -o masked.csv

# JSON Lines 形式のログ。手元の辞書にある人名や固有語も伏せる
sumimask --format jsonl --terms-file terms.txt -o masked.jsonl < events.ndjson

# 日本語と英語が混在する PDF を画像部分も含めて文字認識する
sumimask scans.pdf --ocr-all --lang jpn+eng -o review.txt

# 本文を表示せずに検査する
sumimask --check --report exported.json
```

- `-o` は新規ファイル専用です。既存のファイルがあると停止します。省略すると処理後の本文を標準出力へ書きます。
- `--report` は分類別の件数と出力形式、注意事項を標準エラーに出します。`--json` は処理後の本文も含むので、本文をログに残したくない場合は避けてください。
- `--check` は本文を出しません。終了コードは検出も確認理由もなければ 0、どちらかがあれば 1、処理エラーが 2 です。通常のマスク処理は成功時に 0 を返します。
- `--terms-file` は UTF-8 で1行に1語の辞書を読みます。`--field` は複数指定できます。文字コードは既定で UTF-8 です。`--encoding shift_jis`、`utf-16le`、`utf-16be` も指定できます。

## テキスト処理の対応範囲

| 入力 | 出力と注意点 |
| --- | --- |
| 文字列・標準入力・テキスト・ログ・Markdown・字幕テキスト | 元の文中で検出箇所を置換 |
| CSV・TSV | 先頭行を見出しとして判定し、同じ区切りで出力 |
| JSON・JSONL・NDJSON | キー、数値、配列、入れ子を処理。キーの重複や置換後の衝突はエラー |
| YAML・TOML | JSON に変換。コメントは残らず、YAML の別名やマージは対象外 |
| HTML・XML・EML | 本文のテキストを抽出。属性値、メールの件名、ヘッダー、添付は除外 |
| DOCX・XLSX・PPTX・ODT・ODS・ODP | 本文・表・スライドをテキスト化。表の先頭の空でない行を見出しとして使うため、表題付きの表や縦型の帳票は見落としに注意。数式セル、埋め込み画像や発表者ノートなどは省略 |
| PDF | 文字のないページは文字認識。文字があるページ内の画像も読むには `--ocr-all` を指定。元の文字と認識結果の同一行を照合し、表記の違いにより重複する場合があります |
| PNG・JPEG・TIFF・BMP・WebP | 文字認識したテキストのみ。顔や署名、バーコードは検出しません |

HTML の CSS や Word の継承スタイルで隠した文字も抽出されることがあります。

メール、電話、郵便番号、マイナンバー形式の12桁の数字、カード番号候補、IP・MAC アドレスなどを検出します。氏名・住所・生年月日は、ラベル、敬称、列名などの手掛かりに依存します。長い数値は日時や管理番号も含めて伏せることがあります。音声・動画、旧形式の Office、暗号化 PDF、一般の圧縮ファイルには対応しません。

## Rust での移行

0.2.0 で `Options` の全項目を列挙している場合は `policy: None` を追加します。0.1.0 からは `strict: false` も追加します。`..Default::default()` で構築していればそのまま使えます。新しい規則を有効にするには `policy: Some(Policy::JpAppi)` を指定します。結果の構造体には `policy` と `review` が加わりました。

## Python

```python
from sumimask import mask_text, mask_file, redact_file, redact_bytes

assert mask_text("連絡先：demo@example.org") == "連絡先：[EMAIL]"
result = mask_file("customers.csv", fields=["会員番号"], terms=["見本 太郎"])
print(result.counts)
report = redact_file("input.pdf", "share.pdf", lang="jpn+eng", strict=True)
with open("input.jpg", "rb") as source:
    png, report = redact_bytes(source.read(), "jpeg", lang="jpn+eng", whole_line=True)
```

`mask_bytes(data, "csv")` でメモリ上のデータも処理できます。`mask_file` と `mask_bytes` の結果には `text`、`format`、`counts`、`warnings` が含まれます。

## TypeScript

Node.js 20 以降とインストール済みのコマンドを使います。

```sh
npm install https://github.com/byteflare-co/sumimask/releases/download/v0.3.0/byteflare-co-sumimask-0.3.0.tgz
```

```ts
import { maskText, maskFile, redactFile } from "@byteflare-co/sumimask";

const text = await maskText("電話は090-1234-5678です");
const result = await maskFile("customers.csv", { fields: ["会員番号"] });
const report = await redactFile("input.pdf", "share.pdf", { lang: "jpn+eng", strict: true });
```

## エージェントから使う

コマンドの導入後、[スキルのフォルダ](.agents/skills/sumimask) をエージェントのスキル置き場にコピーします。Codex では `~/.codex/skills/sumimask/SKILL.md` の位置に置きます。依頼例は次のとおりです。

> $sumimask で申込書.pdf の個人情報を行ごと黒塗りして、確認用.pdf に保存して。日本語と英語を対象にして、本文は表示しないで。

> $sumimask で contacts.csv の個人情報と会員番号を伏せて review.csv に保存して。原文も処理後の本文も表示せず、件数だけ報告して。

入力ファイルは最大 32 MiB、本文は 4 MiB、出力本文は 16 MiB、PDF は 32 ページ、画像は 1,300 万画素までです。外部ツールには1回20秒、文書全体で120秒の上限があります。出所を信頼できないファイルは、通信と資源を制限した隔離環境で処理してください。[詳しい仕様](README.md#rules-and-limits)と[安全上の注意](SECURITY.md)も参照してください。

[MIT ライセンス](LICENSE)
