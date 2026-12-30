# Configuração

O Bastion separa configuração não secreta de credenciais. Mantenha comportamento revisável em `bastion.toml`; injete tokens por `.env` ou pelo cofre de segredos do deploy.

## Precedência

O binário carrega primeiro `bastion.toml` (ou o caminho em `BASTION_CONFIG`) e depois variáveis com o prefixo `BASTION__`, usando `__` como separador de níveis.

```bash
BASTION__AGENT__DEFAULT_MODEL=seu-modelo cargo run -- daemon
BASTION__SESSION__DB_PATH=/data/sessions.db cargo run -- daemon
```

## Escolha de provider e modelo

Na TUI local, use `/connect` para ver a configuração segura de um provider e
`/models` para abrir o seletor pesquisável de modelos recomendados. A escolha
é salva ao lado do banco de sessões do daemon e volta automaticamente no próximo
start. `/model` mostra a escolha ativa; `/model reset` remove a preferência e
restaura `agent.default_model` do `bastion.toml`.

As chaves continuam fora da conversa e do TOML: configure-as no `.env` ou no
cofre de segredos do deploy antes de selecionar aquele provider.

### Assinatura do ChatGPT (Codex)

Uma assinatura ChatGPT Plus/Pro pode servir a inferência enquanto o Bastion
mantém o próprio loop, memória, ferramentas e aprovações. No console do daemon:

1. `/auth connect codex [perfil]` — faz o login; `perfil` é um rótulo opcional
   (`trabalho`, `pessoal`) para manter mais de uma conta.
2. `/model codex/<modelo>@<perfil>` — usa a assinatura nos próximos turnos.
3. `/model status` — mostra qual conta e modelo servem o turno e o consumo que
   de fato se conhece.

`/auth status` e `/auth disconnect <perfil>` gerenciam a conexão. Não é o
`/connect codex` da TUI, que faz login do Codex CLI dentro do container para o
backend `codex_app_server`.

O jeito de fazer login é definido no `bastion.toml`:

```toml
[subscriptions.codex]
login = "device"   # padrão: mostra um código para aprovar em qualquer aparelho
# login = "browser" # abre uma URL nesta máquina; callback em 127.0.0.1:1455
```

Use `device` em VPS ou container. `browser` só funciona com o navegador na
mesma máquina do daemon (ou com a porta 1455 redirecionada para ele); se a 1455
estiver ocupada ele usa a 1457, e falha se as duas estiverem.

O conector é `Experimental`: funciona de ponta a ponta, mas faz login como o
client OAuth público do Codex CLI, contra um endpoint que a OpenAI não
documenta.

### Claude no loop do próprio Bastion (API key, Bedrock, Vertex)

Com uma conta paga por token, o Claude atende a inferência e o Bastion fica
com o loop, a memória, as ferramentas e as aprovações (diferente da
assinatura abaixo, em que o Claude Code roda o turno). Escolha o modelo com
`/model`:

| Conta | Id do modelo | Credenciais |
| --- | --- | --- |
| API da Anthropic | `claude-sonnet-4-5` | `ANTHROPIC_API_KEY` |
| Amazon Bedrock | `bedrock/us.anthropic.claude-sonnet-4-5-20250929-v1:0` | `AWS_REGION`, e então uma API key do Bedrock (`AWS_BEARER_TOKEN_BEDROCK`), `AWS_ACCESS_KEY_ID`/`AWS_SECRET_ACCESS_KEY`, chaves estáticas do `AWS_PROFILE` em `~/.aws/credentials`, ou um login do AWS CLI (SSO, assume-role) |
| Google Vertex AI | `vertex/claude-sonnet-4-5@20250929` | `ANTHROPIC_VERTEX_PROJECT_ID`, `CLOUD_ML_REGION` (padrão `global`), e então `GOOGLE_APPLICATION_CREDENTIALS` (chave de service account), `gcloud auth application-default login`, ou o metadata server dentro da Google Cloud |

Qualquer id de modelo ou inference profile do Bedrock funciona depois de
`bedrock/`, e qualquer id do Vertex depois de `vertex/`.
`AWS_ENDPOINT_URL_BEDROCK_RUNTIME` e `ANTHROPIC_VERTEX_BASE_URL` trocam o host
(endpoint de VPC, proxy). Os tokens são renovados antes de expirar e nunca vão
para o log. Para a política de egress, os dois são destinos em nuvem, como a
API da Anthropic. `/connect bedrock` e `/connect vertex` mostram os mesmos
passos.

### Qualquer fornecedor com API compatível com a da OpenAI

Adicione o fornecedor no `bastion.toml` e use os modelos dele como
`<id>/<modelo>`, por exemplo `/model maritaca/sabia-4`:

```toml
[[model_endpoints]]
id = "maritaca"
name = "Maritaca"
base_url = "https://chat.maritaca.ai/api"
api_key_env = "MARITACA_API_KEY"   # o NOME da variável, nunca a chave
models = [
  { name = "sabia-4", context_limit = 128000, capabilities = ["tools", "usage"] },
  { name = "sabiazinho-4", context_limit = 128000, capabilities = ["tools", "usage"] },
]
```

- A chave fica no `.env` ou em `BASTION_SECRETS_DIR`. Sem ela, o fornecedor
  aparece como não conectado e os modelos dele são recusados; o daemon continua
  subindo com outro provider. Mudanças valem depois de reiniciar.
- Só os modelos listados funcionam. Um nome sob um id configurado nunca vai
  parar em outro fornecedor.
- `capabilities` aceita `tools`, `structured_output` e `usage`. Liste só o que o
  fornecedor documenta: uma chamada que precise de outra coisa é recusada antes
  de sair. Não há streaming aqui.
- `base_url` é `https` (`http` só nesta máquina). Para a política de egress, o
  fornecedor é um destino em nuvem: conteúdo só-local nunca chega a ele.

Modelo pago também precisa de preço, no arquivo de `[pricing] overrides`
(mais abaixo). O preço é em USD por token: divida o preço por milhão por
1.000.000 e, se for em reais, pela cotação do dólar que quiser usar. Para o
Sabiá 4 (R$ 5,00 de entrada, R$ 1,25 em cache e R$ 20,00 de saída por milhão)
com uma cotação de exemplo de R$ 5,00:

```json
[{"modelName": "sabia-4", "matchPattern": "(?i)^sabia-4(-[0-9]{4}-[0-9]{2}-[0-9]{2})?$",
  "pricingTiers": [{"name": "Standard", "isDefault": true, "priority": 0, "conditions": [],
    "prices": {"input": 0.000001, "input_cached_tokens": 0.00000025, "output": 0.000004}}]}]
```

### Assinatura do Claude Code

Uma assinatura Claude Pro/Max atende a conversa pelo próprio Claude Code — o
binário `claude` sem modificação, com o seu login — enquanto o Bastion fica
com as permissões, a memória e o registro. Não é um provider de modelo: o
Bastion nunca chama o Claude com a sua assinatura, nunca lê `~/.claude`, nunca
vê nem guarda o token de login e nunca faz login por você. (Para o Claude no
loop do próprio Bastion, use API key, Bedrock ou Vertex, acima.)

1. Instale o Claude Code onde o Bastion roda e faça login você mesmo: `claude
   auth login` (instalação Docker: `docker compose exec -it core claude auth
   login`).
2. `bastion connect claude` (ou `/connect claude`) confere que ele está
   instalado e logado — `claude --version` e `claude auth status`, só isso.
3. `/backend use claude` (a opção 2 do instalador já configura isso numa
   instalação nova).

O Bastion roda o `claude` no modo stream-json, um processo por conversa,
então:

- **Ele pergunta antes de agir.** Antes de o Claude escrever um arquivo ou
  rodar um comando, o turno para e mostra o que ele quer fazer, com o diff.
  Responda `sim` para permitir ou `não` para negar; qualquer outra mensagem
  nega e vira o seu próximo pedido; sem resposta em 10 minutos, é negado.
  Mensagem de canal não autenticado nunca responde o pedido.
- **Ele mantém o contexto** durante toda a conversa; a sessão do Claude fecha
  depois de 30 minutos parada. A sessão do Bastion é a conversa de registro: a
  do Claude é filha dela e, depois de um restart, o Bastion a retoma
  (`claude --resume`).
- **Ele alcança o Bastion** — memória, personas, metas, capabilities e as suas
  tarefas do Bastion (só leitura) — pelo próprio servidor MCP do Bastion, numa
  porta de loopback com um token por owner que só existe na memória do daemon
  e num arquivo privado entregue àquela sessão. Toda chamada passa pela
  política de capabilities, pelo filtro de egress e pela fila de aprovação do
  Bastion.
- **Ele não carrega o seu Claude Code pessoal**: nada de configurações ou
  regras `allow`, hooks, plugins, servidores MCP da sua conta, nem
  auto-memória. Nenhuma variável `ANTHROPIC_*` nem outra credencial chega a
  ele: só o seu login é usado, e o Bastion avisa se o Claude Code disser que
  usou outra coisa.
- Ele roda no sandbox, em `<workspace>/<owner>`, com rede (precisa falar com
  a Anthropic). Cada resposta termina com uma linha dizendo que arquivos ele
  editou. O consumo de tokens é registrado como uso da assinatura, sem custo
  medido.

`acp_claude` e `acpx_claude` (o Claude Code via `claude-agent-acp`, uma
aplicação do Agent SDK) não são mais oferecidos; uma seleção salva de qualquer
um deles agora usa `claude`.

### Workspace

O único diretório onde as ferramentas do Bastion (pack de git, extensões por
subprocesso) e os runtimes externos (Claude Code, Codex, OpenCode) trabalham.
Cada owner ganha `<raiz>/<owner>` para sessões de runtime.

```toml
[workspace]
root = "/home/eu/projetos/bastion-work"
```

Sem essa chave: `BASTION_WORKSPACE_DIR`, depois `$BASTION_DATA_DIR/workspace`,
depois `~/.local/share/bastion/workspace` (`$XDG_DATA_HOME` quando definido) no
Linux ou `~/Library/Application Support/Bastion/workspace` no macOS. O Compose
usa `/bastion-data/workspace`, que persiste. Nunca é o diretório de onde o
daemon foi iniciado.

Ferramentas que executam programas não veem o ambiente do daemon. Servidor MCP
por stdio recebe `PATH`, `HOME`, `TMPDIR`, `LANG`, `LC_ALL` mais o que a tabela
dele nomear (`env = { KEY = "v" }`, `env_passthrough = ["GITHUB_TOKEN"]`,
`cwd`). O pack de git roda com ambiente próprio, sem a sua config global de git
e com hooks do repositório desligados; `git` lê sem aprovação, `git_write`
(init, add, commit, branch) pede aprovação a cada chamada.

### Sandbox

Os programas que o daemon executa — extensões por subprocesso, o pack de git e
os harnesses de agente (Claude Code, Codex, OpenCode) — rodam confinados pelo
sistema operacional: enxergam os diretórios do sistema, o workspace e os
diretórios de estado do próprio CLI (`~/.claude`, `~/.codex`, ...), nunca o
resto do seu home, e só as variáveis de ambiente que receberam.

```toml
[sandbox]
mode = "auto"      # padrão: confina quando o host suporta
# mode = "required" # não inicia sem sandbox (recomendado na instalação desktop)
# mode = "off"
```

O backend é escolhido no boot e aparece no log (`sandbox_ready`): bubblewrap no
Linux quando namespaces sem privilégio funcionam, senão Landlock + seccomp (o
Ubuntu 24.04+ restringe namespaces), Seatbelt no macOS. Harnesses mantêm a rede
(precisam falar com o fornecedor); ferramentas não. Extensões por subprocesso
sempre exigem backend e são recusadas sem ele; a saída explícita
`BASTION_ALLOW_UNSANDBOXED_SUBPROCESS=true` é proibida em modo managed. Um
caminho concedido aparece no local real (`BASTION_GRANTED_PATH_<n>` guarda o
caminho) e uma extensão com escopo de workspace roda com o workspace como
diretório.

### Preços de modelo e orçamentos

`agent.daily_budget_usd` (e o `max_cost_usd` de uma tarefa, e o `budget_usd` do
`[reflector]`) são checados contra o preço do modelo antes de cada chamada. Os
preços vêm da tabela de modelos do Langfuse empacotada no bastion-core — nada é
baixado em tempo de execução. Cada chamada é precificada pelo modelo que de fato
respondeu, contando tokens de cache e de raciocínio; um provider que informa o
próprio custo (OpenRouter) é cobrado por esse custo.

- Um modelo pago que a tabela não conhece é **recusado antes da chamada**, com
  um erro que nomeia o modelo e esta configuração. Adicione-o num arquivo de
  override:

```toml
[pricing]
overrides = "/etc/bastion/model-prices.json"   # mesmo formato do default-model-prices.json do Langfuse
# attribute_namespace = "bastion"              # prefixo dos atributos de custo no span
```

```json
[{"modelName": "meu-modelo", "matchPattern": "(?i)^meu-modelo$",
  "pricingTiers": [{"name": "Standard", "isDefault": true, "priority": 0, "conditions": [],
    "prices": {"input": 0.000001, "output": 0.000002}}]}]
```

  Preços em USD por token. O override vence a tabela empacotada; um arquivo de
  override ausente ou inválido impede o boot.
- Ollama é `local`, e as assinaturas do ChatGPT (Codex) e do Copilot são
  `subscription`: não precisam de preço, custam `0` e nunca consomem o orçamento
  diário. O mesmo vale para harnesses (Claude Code, Codex, OpenCode) rodando no
  próprio login; os tokens continuam registrados.
- Cada chamada gera um span `chat {modelo}` com os atributos de tokens GenAI e
  `<ns>.cost.usd`, `<ns>.cost.price_table` (ex.: `langfuse@868fc7d`, ou
  `…+override`), `<ns>.cost.billing` (`metered`, `subscription`, `local`) e
  `<ns>.owner`. Os dólares do span são os mesmos cobrados do orçamento.

### Busca na web e ferramentas pré-aprovadas

O `browser` lê uma página; o `web_search` encontra as páginas. Ele manda uma
busca ao Google pela [SerpAPI](https://serpapi.com) e devolve título, link,
trecho e data, marcados como não confiáveis. Coloque `SERPAPI_API_KEY` no
`.env`; sem ela, a ferramenta recusa a chamada. As duas ferramentas acessam a
web, então as duas param na aprovação a cada chamada.

`[approvals] auto_approve` deixa ferramentas nomeadas rodarem sem perguntar —
por exemplo, uma pesquisa que pediria uma aprovação por página:

```toml
[approvals]
auto_approve = ["browser", "web_search"]   # nomes exatos; "*" é recusado
```

Só nomes exatos são aceitos, então pré-aprovar uma ferramenta nunca inclui
outra que apareça depois. A lista é aplicada uma vez, no boot, e registrada no
log (`approvals_auto_approve`); um nome que não existe aparece como
`approvals_auto_approve_missing`. A lista de ferramentas da persona, os níveis
de egress e a marcação de não confiável continuam valendo. Deixe de fora as
ferramentas que agem por você — mandar mensagem, canais, apagar memória,
dispositivos: a aprovação delas é o que impede uma página lida de fazer o
agente agir.

## Ajustes principais

| Área | Chave | Finalidade |
| --- | --- | --- |
| Agente | `agent.default_model` | Nome do modelo usado pelo runtime. |
| Agente | `agent.daily_budget_usd` | Orçamento diário configurado. |
| Sessão | `session.db_path` | Local do banco SQLite de sessões. |
| Sessão | `session.autocompact_threshold` | Limiar de compactação. |
| Logs | `logging.log_path` | Arquivo de logs JSON. |
| TUI | `tui.theme`, `tui.accent` | Preset RGB ou cor customizada do terminal. |
| TUI | `tui.mascot`, `tui.animations`, `tui.game`, `tui.pet` | Exibição, progressão e pet pack opcional. |
| MCP | `mcp.tool_call_timeout_secs` | Timeout de chamadas de ferramentas. |
| Aprovações | `approvals.auto_approve` | Ferramentas que rodam sem perguntar (ver [Busca na web e ferramentas pré-aprovadas](#busca-na-web-e-ferramentas-pré-aprovadas)). |

## Segredos e variáveis

Coloque os valores abaixo em `.env`, jamais no TOML versionado.

| Variável | Uso |
| --- | --- |
| `TELEGRAM_BOT_TOKEN` | Canal Telegram. |
| `SERPAPI_API_KEY` | `web_search` (SerpAPI). Sem ela, a ferramenta recusa toda chamada. |
| `BASTION_PUBLISH_HOST`, `BASTION_HTTP_PORT` | Interface e porta publicadas pelo Compose; o padrão é `127.0.0.1:8080`. |
| `BASTION_WEBHOOK_ADDR` | Endereço de bind interno do webhook/pareamento mobile no container. |
| `APP_JWT_SECRET` | Assinatura JWT do webhook e do pareamento mobile. |
| `BASTION_BOOTSTRAP_TOKEN` | Acesso inicial de API/TUI limitado ao proprietário; rotacione depois do onboarding. |
| `BASTION_INFER_TOKEN` | Autentica chamadas dos sidecars ao gateway de inferência. |
| `WHATSAPP_PHONE_NUMBER_ID`, `WHATSAPP_ACCESS_TOKEN`, `WHATSAPP_APP_SECRET`, `WHATSAPP_VERIFY_TOKEN` | Canal WhatsApp Cloud API. |
| `DISCORD_BOT_TOKEN` | Canal Discord. |
| `SLACK_BOT_TOKEN`, `SLACK_APP_TOKEN` | Slack Socket Mode. |
| `BASTION_OTEL_STDOUT` | Habilita exportação OpenTelemetry no stdout quando `true`. |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Habilita exportação OTLP/gRPC. |

## Identidades e canais

A tabela `[[identity]]` associa um `owner_id` canônico a identificadores específicos de canal. Um remetente não mapeado é rejeitado.

```toml
[[identity]]
owner_id = "mario"
telegram_chat_id = "12345678"
discord_user_id = "111222333444555"
slack_user_id = "U01ABCDEF"
email_address = "mario@example.com"
```

O webhook local vem habilitado; canais externos vêm desabilitados. Um canal só inicia com `enabled = true` e todas as credenciais obrigatórias no ambiente. Veja [Canais](canais.md).

No Compose, o mesmo `bastion.toml` é usado com overrides `BASTION__...` para caminhos e URLs internas. Não existe um segundo arquivo de configuração.

## Checklist seguro

- Mantenha `.env` fora do Git e rotacione qualquer segredo exposto.
- Mapeie somente pessoas autorizadas.
- Comece por um canal e valide os logs antes de habilitar outro.
- Trate mensagens públicas de Discord/Slack e e-mail recebido como conteúdo não confiável.
- Avalie privacidade antes de habilitar eventos de conteúdo na telemetria.
