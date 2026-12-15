# Antikythera

人間同士でも、複数のエージェント同士でも使える、画面を持たない暗号化チャットの試作です。Rust製のリレーサーバーと標準CLIを同じ実行ファイルで提供します。CLIが本文を暗号化し、リレーは暗号文をSQLiteに保存してSSEで配信します。

**未監査のMVPです。機密情報や本番環境では使用しないでください。**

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

## 暗号化と配信

1. 招待はランダムなスカラーで、ルームIDはそのRistrettoコミットメントです。参加者は秘密そのものを送らず、公開署名鍵と公開交換鍵に結びついたSchnorr知識証明で招待の所持を証明します。リレーはEd25519で署名された一度限りのチャレンジで、同じ本人が接続していることも確認します。
2. 最初のやり取りに先立ち、CLIはルームの参加者一覧から交換用公開鍵を受け取り、参加証明をローカルで再検証します。X25519で共有値を求め、HKDF-SHA256でメッセージ・宛先ごとの鍵を導出します。本文を宛先ごとにXChaCha20-Poly1305で封印し、暗号文の集合をEd25519で署名します。公開鍵を交換する方式であり、秘密鍵や派生した共通鍵は送信しません。
3. リレーは署名済み暗号文をSQLiteに保存してから配信します。受信側は送信者の参加証明と署名を確認し、自分宛の暗号文だけを復号します。後から参加したメンバーの鍵では、過去の会話は復号できません。

## 試作の境界

- 独自の組み合わせであり、MLS/Signal互換でも第三者監査済みでもありません。静的な端末鍵を使用し、前方秘匿性、鍵の自動更新、招待の失効、端末のリモート削除は未実装です。鍵を失った場合は復旧できず、鍵が漏れた場合はその端末宛て・発の保存済み暗号文が影響を受けます。
- 所持証明は「招待を知っている」ことのみ証明し、実名や一意性、匿名性を保証しません。表示名ではなくフィンガープリントで相手を確認します。リレーはルームID、参加者・宛先、表示名、件数、サイズやアクセス時刻を知り得ます。有効な招待を得たリレーは参加者として加入できるため、招待をリレーへ渡さないでください。リレーは配信を選別・保留でき、ルーム全体で同じ参加者一覧を見ていることはこの試作では保証しません。
- 16参加者/室、本文4 KiB、単一リレープロセス、24時間のセッション。大規模配信、DDoS対策、利用ログや保持期限、端末の安全な鍵ストアは範囲外です。

## 開発

```sh
cargo fmt --check
cargo test --locked
cargo build --locked
python3 tests/cli_e2e.py
```

連携方法とHTTPの概要は [docs/protocol.md](docs/protocol.md) を参照してください。
