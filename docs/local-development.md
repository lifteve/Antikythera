# ローカル導入: SQLite + S3互換ストレージ

リレーとCLIはホストで実行し、添付用のS3互換ストレージだけをDocker Composeで起動します。
リレーの状態は `.antikythera-local/relay.sqlite`、暗号化済みチャンクは Composeの
名前付きボリューム `object-data` に残ります。R2などの外部アカウントは不要です。

## 並行開発でビルドを再利用する

通常のクローンで Cargo 1.91 以降を使う場合、作業ごとに次の手順で
最新の `origin/main` からブランチを作れます。実行には GitHub への接続が必要です。

```sh
sh scripts/worktree.sh feat/example
cd .worktrees/feat-example
cargo build --locked
target/debug/antikythera --help
```

ブランチ名の `/` はディレクトリ名では `-` になります。同名の作業場所が
存在する場合は別名を選んでください。既存の Cargo ホームと Rust を使い、
`.worktrees/.cargo/config.toml` で中間生成物を本体の `target` に集約します。
実行ファイルは各作業場所の `target/debug` に残ります。ソースや依存バージョン、
機能フラグが変われば再ビルドが発生します。共有するのは信頼できるコードに限定し、
共有キャッシュも消す `cargo clean` は他の作業中には避けてください。

PR への反映と未追跡・無視ファイルの確認後、本体のルートから削除します。
必要なローカルデータは先に退避してください。

```sh
git -C .worktrees/feat-example status --short --ignored
git worktree remove .worktrees/feat-example
```

## 1. 起動

Git、最近の安定版Rust/Cargo、Cコンパイラ（同梱SQLite用）、Docker Engine / Docker Desktop
とCompose v2が必要です。デモはPython 3.11以上も使います。RustFSは公式1.0.7の
マルチアーキテクチャのダイジェストで固定しています（Linux arm64/amd64コンテナ）。

```sh
git clone https://github.com/lifteve/Antikythera.git
cd Antikythera

# 未マージのPRを試すときだけ:
git switch --track origin/feat/room-file-attachments

test -f .env || cp .env.example .env
mkdir -p .antikythera-local
docker compose up -d --wait object-store
docker compose run --rm --no-deps bucket-init

set -a
. ./.env
set +a
cargo build --locked
target/debug/antikythera serve --bind "$ANT_RELAY_BIND" --db "$ANT_DB_PATH"
```

`bucket-init` はテスト用の非公開バケットを作ります。すでにあればそのまま成功します。
ポートが競合する場合は `.env` の `ANT_DEV_S3_PORT` を変更すると
`ANT_S3_ENDPOINT` も追従します。リレー側は `ANT_RELAY_BIND` と
`ANT_RELAY_URL` の両方を変更します。テスト用の待受けはループバックのままにしてください。

Dockerが `all predefined address pools have been fully subnetted` を返す場合は、
既存のDocker/VPN/LANと重複しない空きサブネットを `.env` の
`ANT_DEV_DOCKER_SUBNET` に指定し、同梱のオーバーライドを使います。

```sh
docker compose -f compose.yaml -f compose.network.example.yaml up -d --wait object-store
docker compose -f compose.yaml -f compose.network.example.yaml run --rm --no-deps bucket-init
```

この方法を使ったときは、再起動や `down` にも同じ2つの `-f` を指定します。
Docker全体の設定変更やコンテナの一括削除は不要です。

## 2. 2クライアントで添付を送受信

別のターミナルでリポジトリ直下から実行します。Alice/Bobの2プロフィールを作り、
Bobが参加できる鍵世代を確定してから、11 MiBのファイルを2チャンクで送り、
SSEを受信して復号後のSHA-256を照合します。

```sh
set -a
. ./.env
set +a
curl -fsS "$ANT_RELAY_URL/health"
python3 scripts/smoke-local.py --keep .antikythera-local/demo
```

`"result": "pass"` と `bytes: 11534336` が成功の目印です。再実行するときは
`--keep` を省くか、まだ存在しないディレクトリを選びます。1操作ずつ試す場合:

```sh
A=target/debug/antikythera
D=$(mktemp -d .antikythera-local/manual.XXXXXX)

"$A" --relay "$ANT_RELAY_URL" invite --output "$D/room.invite"
"$A" --relay "$ANT_RELAY_URL" join --invite "$D/room.invite" --profile "$D/alice.profile.json" --name Alice
BOB=$("$A" --relay "$ANT_RELAY_URL" join --invite "$D/room.invite" \
  --profile "$D/bob.profile.json" --name Bob | python3 -c 'import json,sys; print(json.load(sys.stdin)["member"])')
"$A" --relay "$ANT_RELAY_URL" epoch-rotate --profile "$D/alice.profile.json" --member "$BOB"

dd if=/dev/urandom of="$D/source.bin" bs=1048576 count=11
ID=$("$A" --relay "$ANT_RELAY_URL" attach --profile "$D/alice.profile.json" \
  --file "$D/source.bin" --resume "$D/source.upload-state.json" | \
  python3 -c 'import json,sys; print(json.load(sys.stdin)["attachment_id"])')

# 履歴からSSE通知を受信します。--limitを省けば常時待ち受けします。
"$A" --relay "$ANT_RELAY_URL" listen --profile "$D/bob.profile.json" --limit 1
"$A" --relay "$ANT_RELAY_URL" download --profile "$D/bob.profile.json" --id "$ID" --output "$D/received.bin"
cmp "$D/source.bin" "$D/received.bin"
openssl dgst -sha256 "$D/source.bin" "$D/received.bin"
```

実機のRustFS 1.0.7で、11 MiBの添付・SSE通知・復号・SHA-256一致と、リレーと
ストレージを停止・起動した後の再ダウンロードまで確認しています。

両ファイルのSHA-256が同じなら完了です。中断時は同じ送信元ファイルと同じ
`--resume` を指定して再実行します。内容を変えた場合は新しい再開ファイルを使います。
参加・離脱の反映は、Aliceが許可するメンバーをすべて指定して `epoch-rotate` を再実行します。

## 3. 再起動・片付け

- `Ctrl+C` でリレーを止めます。長時間の `listen` は先に終了してください。
- `docker compose down` でコンテナを止めてもボリュームとホスト上のSQLiteは残ります。
  手順1の起動コマンドで再開し、同じプロフィール・添付IDで再ダウンロードできます。
  自動デモのBobは `.antikythera-local/demo/bob.profile.json` です。
  再ダウンロード時は別の出力ファイル名を使ってください。
- テストデータを削除するなら、このプロジェクト直下で `docker compose down -v` を
  実行するとチャンク用ボリュームが消えます。SQLiteとデモファイルは別なので、
  リレー停止後に `.antikythera-local/` 内のテストデータを削除してください。
  他のプロジェクトにも影響する `docker system prune` は不要です。

## 設定とR2への切り替え

| 設定 | ローカル | R2などに切り替えるとき |
| --- | --- | --- |
| `ANT_S3_ENDPOINT` | `http://127.0.0.1:19090` | リレーと全クライアントから到達できるHTTPSオリジン。R2は `https://<account-id>.r2.cloudflarestorage.com`。バケット名、パス、カスタムドメインは付けません。 |
| `ANT_S3_BUCKET` | initが作る `antikythera-dev` | 事前作成した非公開バケット |
| `ANT_S3_REGION` | `us-east-1` | R2は `auto`。他のS3互換サーバーではその設定に合わせます。 |
| `ANT_S3_ACCESS_KEY_ID` / `ANT_S3_SECRET_ACCESS_KEY` | 固定のローカル検証用 | 対象バケットに限定したS3 APIの読み書き資格情報。資格情報はリレーだけに設定し、クライアントには短命の署名付きURLだけを渡します。 |
| `ANT_RELAY_BIND` / `ANT_RELAY_URL` | ループバックの待受け／クライアント接続先 | 例のシェル変数なので `serve --bind` / `--relay` に渡します。別マシンから接続するならリレーの手前でTLSを終端し、SSEのバッファリングを無効化してください。 |
| `ANT_DB_PATH` | `.antikythera-local/relay.sqlite` | `serve --db` に渡す永続ディスク上のファイル。SQLiteとオブジェクトの保持・バックアップは別々に設定します。 |
| `ANT_DEV_S3_PORT` | ComposeとローカルURLだけに使用 | R2では不要 |

R2の試行には新しいSQLiteファイルを使うか、既存のオブジェクトも移してください。
署名にはURLのホストとパスを使うので、コンテナ内部の
`http://object-store:9000` をリレーに指定すると、ホストや別端末のクライアントは添付を取れません。
固定のテスト用資格情報、平文HTTP、単一ノード構成を公開環境に流用しないでください。
R2実接続とHTTP/3接続・速度はこのローカル構成では検証しません。

Composeなしでの回帰テストは
`cargo build --locked && python3 tests/cli_e2e.py && python3 tests/attachments_e2e.py`。
テストは独立したローカルフィクスチャを起動し、ComposeのRustFSとは別に動きます。
