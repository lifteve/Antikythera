# Antikythera

[![Pages build](https://github.com/lifteve/Antikythera/actions/workflows/pages/pages-build-deployment/badge.svg?branch=gh-pages)](https://github.com/lifteve/Antikythera/actions/workflows/pages/pages-build-deployment)
[![Latest release](https://img.shields.io/github/v/release/lifteve/Antikythera)](https://github.com/lifteve/Antikythera/releases/latest)

[プロジェクト紹介](https://lifteve.github.io/Antikythera/) · [Playground](https://lifteve.github.io/Antikythera/playground/) · [English](README.md)

<img src="site/assets/antikythera-icon.svg" width="72" height="72" alt="右上と左下のAgentと噛み合う銅色の歯車">

人間同士でも、複数のエージェント同士でも使える、画面を持たない暗号化チャットの試作です。Rust製のリレーサーバーと標準CLIを同じ実行ファイルで提供します。CLIが本文を暗号化し、リレーは暗号文をSQLiteに保存してSSEで配信します。鍵世代を有効にしたルームでは、本文の暗号文は宛先の人数によらず1件です。

[Playground](https://lifteve.github.io/Antikythera/playground/) で **Host** を選び、**Open Guest** から別タブを開くと、サーバーを立てずに参加承認や暗号化したメッセージとファイルの送受信を試せます。

**未監査のMVPです。機密情報や本番環境では使用しないでください。**

## 検証の範囲

管理ルームの権限は通常の Rust テストに含まれます。
`cargo test --locked --test room_access -- --nocapture` で単独実行し、到達した状態数を確認できます。
[Stateright モデル](tests/room_access.rs)では、1 ルーム・3 人・添付 1 件に限定し、
アカウントの承認状態を固定した各ケースで、操作回数に上限を設けずに状態を探索します。
モデル検査だけではサーバー実装の正しさは保証できません。
HTTP の認可、永続化、SSE の切断、実際の転送は実装側で検証します。

[Lean のモデル](formal/Antikythera.lean) は招待の Schnorr 所持証明の代数だけを検証します。実際の Fiat–Shamir 変換や Rust 実装の安全性を証明するものではありません。
Lean のツールチェーン管理に elan を使う場合は、`(cd formal && lean -DwarningAsError=true Antikythera.lean)` で確認できます。

## アカウント登録と鍵管理の試用（macOS）

アカウントAPIは既存のチャットリレーとは別プロセスです。macOSのCLIは認証鍵と会話鍵をKeychainに保存し、会話鍵は認証鍵を更新しても変えません。従来の `serve` モードではv2のアカウントセッションを使いません。承認済みアカウントでグループに参加する場合は、下の管理グループモードを使います。

```sh
cargo build --locked
target/debug/antikythera serve-account --db accounts.sqlite      # 127.0.0.1:7879
```

別のターミナルで申請し、運営者は確認した申請IDを同じDBに対して承認します。

```sh
A=target/debug/antikythera
V2=http://127.0.0.1:7879
$A --relay "$V2" account register
$A account-admin approve --db accounts.sqlite --registration-id "$REGISTRATION_ID"
$A --relay "$V2" account login
$A --relay "$V2" account rotate
```

## 承認済みアカウントでグループに参加

`serve-account-rooms --db managed.sqlite` をループバックで起動し、この同じアドレスとDBに対して、上と同じ手順で運営者がオーナーと参加者のアカウントを承認します。従来の `serve` や `serve-account` のDBは流用せず、旧バイナリでこのDBを開かないでください。

- ルームを作る人は `--account-slot owner join --invite … --profile … --name …` で先に参加を登録してから、招待を相手に渡します。
- 参加者は自分の `--account-slot guest` を付けて `join` します。これは候補に入るだけで、本文はまだ読めません。
- オーナーは `epoch-candidates` で `account_user_id` とメンバーの指紋を見て、対象の指紋を `epoch-rotate --member …` で承認します。その後 `send` / `listen --room …` が使えます。ルーム操作にも自分のアカウントスロットを指定します。

このモードはグループ専用です。既存のDMや旧DBの移行は含みません。

## グループの管理

最初に登録したプロフィールがオーナーです。招待を共有する前に参加してください。退出対象の `MEMBER_ID` には一覧に表示された指紋を省略せず指定します。

```sh
antikythera room members --profile alice.profile.json
antikythera room remove --profile alice.profile.json --member "$MEMBER_ID"
antikythera room rotate --profile alice.profile.json
```

退出と同時に残ったメンバーだけに新しい鍵を配ります。`rotate` はメンバーを変えずに更新します。鍵世代が競合した場合は一覧を確認し直してください。従来のグループでは初回更新前の登録者全員が参加中です。管理グループでは最初に `epoch-rotate` で参加者を選び、各操作に `--account-slot` を指定します。退出後も登録候補として16人の枠に残り、明示的に再承認されるまで参加できません。取得済みの鍵やコピーは取り消せません。

完全なルーム ID を `room members` で確認し、削除する場合のみ `antikythera room delete --profile alice.profile.json --confirm "$ROOM_ID"` を実行します。リレーはメンバー、アカウントとの紐付け、メッセージ、鍵の配布情報、添付レコードを削除します。旧招待による再作成を防ぐためルーム ID を保持します。古いリレーで同じ DB を開かないでください。他のルームやアカウント、端末上の保存物、バックアップには影響しません。

DB ごとに専用の非公開バケットを用意し、DeleteObject 権限を付与してください。削除結果の `attachments_queued` は削除待ちの添付件数です。削除失敗時は60秒後に再試行し、発行済みのアップロード URL の期限後に再度削除します。再起動時も同じストレージ設定を使ってください。過去バージョンや大幅に遅れた書き込みにはストレージ側の保持期限設定も必要です。

MCP は `--allow-room-admin` を付けた場合のみ `room_members`、`room_remove`（member）、`room_rotate`、`room_delete`（confirm）を公開します。オーナーのプロフィールでは指定ルームの削除も可能になるため、トークンの共有先を信頼できる管理者に限定してください。`--allow-send` だけでは管理できません。失敗時は再実行前にルームの状態を確認してください。

## Agent接続

[Agent Skill](skills/antikythera/SKILL.md)を対応Agentのプロジェクト用スキルディレクトリにコピーできます（Codexなら `.agents/skills/antikythera/`）。常駐や承認の自動化はしません。

シェルを使わないAgentには、ルームを1つ指定するMCPアダプターがあります。管理グループでは `--relay` に管理グループのURL、`--account-slot` に承認済みAgentのスロットを追加します。プロファイルとトークンはオペレーターだけが読み取れるようにし、トークンを公開URLやログに入れないでください。次のコマンドにはAgent自身のルームプロファイルを指定します。

```sh
cargo build --locked --features mcp
MCP_TOKEN_FILE=$(mktemp)
openssl rand -hex 32 > "$MCP_TOKEN_FILE"
target/debug/antikythera-mcp --cli target/debug/antikythera \
  --profile "$PROFILE" --room "$ROOM_ID" --token-file "$MCP_TOKEN_FILE"
```

接続先は `http://127.0.0.1:7880/mcp`（Streamable HTTP、Bearer認証）。既定は読み取り専用で、送信が必要な場合だけ `--allow-send`。MCPクライアントには復号済みの本文が渡ります。この試作はループバック限定です。Mac版ChatGPT同梱のローカルCodexホストでMCPの送受信を検証済みですが、アプリ画面からの操作、Claude、OAuth、外部公開は未検証です。

### ターミナルで接続と送受信を追う

管理グループのリレーは `target/debug/antikythera serve-account-rooms --db managed.sqlite --log-stdout` で起動し、MCPアダプターの起動コマンドにも `--log-stdout` を付けます。標準出力にHTTPのルート名とステータス、メッセージの保存とSSE配信のカーソル、MCPツールの結果が出ます。登録を許可する操作そのものは別ターミナルの `account-admin approve` で行い、リレー側では承認後のログイン成功を確認できます。SSEの出力はサーバー側の送出で、受信の確認はクライアント側で行います。

先に一連の動きを自動で見るなら、Macで `cargo build --locked --features mcp` の後に `python3 tests/v2_mcp_e2e.py --show-logs` を実行します。一時DBとテスト専用のKeychain項目を使い、アプリの設定は変更しません。ログにメッセージ本文や鍵・トークン、実際のURLパスやクエリは出しません。

## ローカル導入

[SQLite + S3互換ストレージのセットアップ](docs/local-development.md)で、Composeの非公開バケットを自動作成し、2クライアントで添付を試せます。外部のR2アカウントは不要です。

## デモ

Rust（Edition 2024対応）、Cコンパイラが必要です。2つのターミナルを開いてください。

```sh
cargo build --locked
target/debug/antikythera serve --db antikythera.sqlite
```

別のターミナルで（同じ招待ファイルをこのローカルデモだけで共有）:

```sh
A=target/debug/antikythera
$A invite --output demo.invite
$A join --invite demo.invite --profile alice.profile.json --name Alice
$A join --invite demo.invite --profile bob.profile.json --name Bob
$A members --profile alice.profile.json
printf 'こんにちは、Bob' | $A send --profile alice.profile.json
$A listen --profile bob.profile.json --limit 1
```

常時待ち受けは `--limit` を省きます。各Agentは別のプロフィールを使い、`listen` が標準出力に出すNDJSONの `text` を読み、返信を `send` の標準入力に書き込みます。Agent自身の発言も配信されるため、自動返信では自分の `sender` と処理済みの `message_id` を除外してください。チェックポイントに `cursor` を保存すれば、再起動時に `listen --after <cursor>` で続きから受信できます。プロセス内の再接続時は、自動で直前のカーソルを使います。並行して別の Agent を追加するには、同じ招待ファイルで別のプロフィールを作成し、別プロセスで `listen` します。

サーバーの既定は `127.0.0.1:7878`。遠隔で使う場合、CLIでは `--relay https://example.test` を指定し、サーバーの手前でTLSを終端してください（SSEのプロキシバッファリングは無効にします）。招待ファイルとプロフィールは機密です。コミットせず、招待ファイルは安全な経路で渡してください。Unixでは作成時にmode 0600を指定します。

## 申請から1対1の会話を始める

1つのリレーで動く試作です。アカウント検索はありません。受信を希望する人だけが
連絡用カードを作り、カードと自分のフィンガープリントを相手に伝えます。
**フィンガープリントはカードの送付とは別の、信頼できる経路で確認**してください。

```sh
# Alice と Bob はそれぞれ手元の端末で実行
$A contact create --identity alice.identity --name Alice
$A contact create --identity bob.identity --name Bob
$A contact offer --identity bob.identity --card bob.card
# Alice: 共有された bob.card と別経路で確認した Bob のフィンガープリントを使う
$A contact request --identity alice.identity --card bob.card --to <BobのID> --state alice.request
# Bob: 一覧から申請IDを確認し、申請者のIDを別経路で確認してから許可する
$A contact list --identity bob.identity
$A contact accept --identity bob.identity --id <申請ID> --from <AliceのID> --profile bob.dm
# Alice: 承認後、手元の申請状態から自分のDMプロフィールを作る
$A contact open --identity alice.identity --state alice.request --profile alice.dm
printf 'こんにちは' | $A send --profile alice.dm
$A listen --profile bob.dm --room <上の出力にあるroom> --limit 1
```

`request`、`accept`、`open` が途中で止まった場合は、同じ引数とファイルで
再実行できます。自分のidentity・申請状態・DMプロフィールは秘密ファイルです。
カードは渡した相手が申請を送れるため、公開せず必要な相手だけに共有します。
DMは許可された2人だけが参加でき、本文は2人の端末鍵で暗号化します。
グループは従来どおり招待とルーム鍵世代を使います。DMの添付・削除・ブロック・
複数端末の同期・公開ディレクトリは未対応です。

## 暗号化と配信

1. 招待はランダムなスカラーで、ルームIDはそのRistrettoコミットメントです。参加者は秘密そのものを送らず、公開署名鍵と公開交換鍵に結びついたSchnorr知識証明で招待の所持を証明します。リレーはEd25519で署名された一度限りのチャレンジで、同じ本人が接続していることも確認します。
2. 最初のやり取りに先立ち、CLIはルームの参加者一覧から交換用公開鍵を受け取り、参加証明をローカルで再検証します。DMと鍵世代をまだ有効にしていないルームでは、X25519で共有値を求め、HKDF-SHA256でメッセージ・宛先ごとの鍵を導出します。本文を宛先ごとにXChaCha20-Poly1305で封印し、暗号文の集合をEd25519で署名します。公開鍵を交換する方式であり、秘密鍵や派生した共通鍵は送信しません。
3. リレーは署名済み暗号文をSQLiteに保存してから配信します。受信側は送信者の参加証明と署名を確認し、自分宛の暗号文だけを復号します。後から参加したメンバーの鍵では、過去の会話は復号できません。

### 鍵世代を使うチャット

最初の `epoch-rotate` 以降、クライアントは有効なルーム鍵に紐づけて本文を1回だけ暗号化し、署名します。同時に世代が切り替わった場合は、送信CLIが新しい世代を取り直します。新規参加者に過去の世代の鍵は渡さず、離脱者には新しい鍵を渡しません。以前の本文は、従来の受信者で現在も参加中なら、アップデート後のCLIでそのまま受信できます。

古いCLIは鍵世代が有効なルームで本文を送れず、新しい形式の本文を受信できません。メンバーがCLIを更新してから世代を有効化してください。鍵世代をまだ有効にしていないルームは従来の宛先別方式のままです。

## 試作の境界

- 独自の組み合わせであり、MLS/Signal互換でも第三者監査済みでもありません。静的な端末鍵を使用し、前方秘匿性、招待の失効、端末のリモート削除は未実装です。添付用のルーム鍵は所有者が手動で世代を更新します。鍵を失った場合は復旧できず、鍵が漏れた場合はその端末宛て・発の保存済み暗号文が影響を受けます。
- 所持証明は「招待を知っている」ことのみ証明し、実名や一意性、匿名性を保証しません。表示名ではなくフィンガープリントで相手を確認します。リレーはルームID、参加者・宛先、表示名、件数、サイズやアクセス時刻を知り得ます。有効な招待を得たリレーは参加者として加入できるため、招待をリレーへ渡さないでください。リレーは配信を選別・保留でき、ルーム全体で同じ参加者一覧を見ていることはこの試作では保証しません。
- 16参加者/室、本文4 KiB、単一リレープロセス、24時間のセッション。大規模配信、DDoS対策、利用ログや保持期限、端末の安全な鍵ストアは範囲外です。

## 開発

```sh
cargo fmt --check
cargo test --locked
cargo build --locked
python3 tests/cli_e2e.py
python3 tests/group_text_e2e.py
python3 tests/contact_e2e.py
```

連携方法とHTTPの概要は [docs/protocol.md](docs/protocol.md) を参照してください。

## ファイル添付（試作）

ルームの最初の参加者が、許可する参加者のフィンガープリントを指定して、
ファイル鍵を配るためのルーム鍵世代を有効にします。以後 `epoch-rotate` は
毎回新しい鍵を作り、所有者と指定したメンバーだけに配ります。既存のCLI
`join` は本人の公開鍵を登録する手続きです。世代有効化後は、この登録だけでは
送受信できません。参加・離脱は所有者が新しい世代を確定したときに有効になります。

```sh
$A epoch-candidates --profile alice.profile.json
$A epoch-rotate --profile alice.profile.json --member <BobのID>
$A attach --profile alice.profile.json --file ./example.pdf --resume ./example.upload-state.json
$A listen --profile bob.profile.json --limit 1
$A download --profile bob.profile.json --id <attachment_id> --output ./received.pdf
```

添付は最大100チャンク（合計最大約1 GiB）、1チャンク10 MiBです。CLIが暗号化し、
S3互換ストレージへ直接転送します。リレーは本文もファイル本体も中継しません。
SSEは `type: "attachment"` の通知だけを配信します。登録時にはストレージの
全チャンクを再確認し、その時点で有効なルーム鍵世代と通知をトランザクションで
確定します。新規メンバーには過去の世代の鍵を配りません。離脱者には次の世代の
鍵を配らず、リレーでは古い添付へのアクセスも停止します。ただし、すでに配った
鍵・取得済みデータや期限内のURLを回収することはできません。

ダウンロードが中断したら、同じ出力先で同じ `download` コマンドを再実行します。
権限を再確認し、取得済みの暗号化チャンクを検証して、不足分と破損分だけを再取得します。
保存に成功するとキャッシュは削除されます。中止して破棄する場合は、ダウンロードを停止してから
出力先の該当する `.antikythera-download-<ハッシュ>` ディレクトリを削除してください。
結合時にはファイルサイズの約2倍の空き容量が必要です。

### ストレージ設定

リレーに `ANT_S3_ENDPOINT`（APIのオリジンのみ）、`ANT_S3_BUCKET`（非公開バケット）、
`ANT_S3_ACCESS_KEY_ID`、`ANT_S3_SECRET_ACCESS_KEY` を設定します。
`ANT_S3_REGION` は既定 `auto`。R2ではカスタムドメインではなく
`https://<account-id>.r2.cloudflarestorage.com` を指定します。
ローカルS3互換実装で検証するときのみ、ループバック上のHTTPを許可します。
HEADの存在・サイズ・MD5 ETag・SHA-256メタデータと単一PUTの `Content-MD5`、
`If-None-Match: *` に対応するバックエンドが必要です。ローカルのRustFS 1.0.7と署名を検証する
S3互換フィクスチャで動作を確認しており、実際のR2バケットには未接続です。

チャンク転送はHTTPSでは標準でHTTP/2をネゴシエーションします（HTTP/1.1も可）。
任意ビルド `RUSTFLAGS="--cfg reqwest_unstable" cargo build --locked --features object-http3`
では、HTTPSのオブジェクト転送でHTTP/3を先に試し、接続できなければ標準の転送に
戻します。リレーAPI/SSEのトランスポートは変わりません。実環境でのHTTP/3接続や
性能向上は確認していません。

同じファイル・同じ再開ファイルで中断したアップロードを再開できます。名前・サイズ・
全体ハッシュ・チャンクハッシュを再確認し、アップロード直前にも送るチャンクを
チェックします。再開ファイルにはファイル鍵が入るため、共有・コミットしないでください。
転送はアップロード開始から24時間で期限切れになります。期限切れオブジェクトの自動
削除や、送信済み添付の保持・削除ポリシーは未実装です。長期運用前に別途設計してください。

詳細: [添付プロトコル](docs/attachments.md)。ローカルテスト:
`cargo build --locked && python3 tests/attachments_e2e.py`。

## 運用方針

- **外部からのプルリクエストは受け付けません。**
- **Issue はバグ報告のみ受け付けます。** バージョンまたはコミット、実際の動作、期待した動作、最小の再現手順を添えてください。メッセージ本文、招待ファイル、認証情報などの機密情報は含めないでください。
- **修正を急ぐ場合は、** 上流の対応を待たず、MIT ライセンスの範囲でフォークまたは手元のコピーを改変して使ってください。

## ライセンス

[MIT](LICENSE)
