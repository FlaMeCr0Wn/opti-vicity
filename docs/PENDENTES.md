# Pendentes: otimização, melhorias e portas

A lista do que falta fazer no opti-vicity, para não se perder entre as sessões. Ela fica no
repositório e muda junto com o código: ao terminar um item, mova-o para "Feito" com o commit.

Medições num só PC (Ryzen 7 5800X3D, RTX 3080 Ti 12 GB, 32 GB de RAM), salvo quando outro é
citado. Nesse PC o frame é limitado pela CPU: a preparação do frame leva 50-60 ms, e a espera
pela placa fica abaixo de 1 ms.

Regra de sempre: mude uma coisa por vez e meça no mesmo trajeto antes de dizer que melhorou.

---

## 1. Carregamento e travadas (o foco principal)

| # | Item | O que se sabe | Próximo passo |
|---|---|---|---|
| 1.1 | **Preparo por prioridade** | Uma sessão de 20 min usa uns 3.600 pipelines, 4% dos ~84 mil. Hoje o jogador novo espera o Preparo inteiro (11-22 min) antes de jogar | Compilar primeiro a lista do começo (`early-pipelines.txt`), liberar o Jogar e compilar o resto no launcher quando o jogo estiver fechado (o `warm-done.txt` já retoma de onde parou) |
| 1.2 | **~12% dos desenhos pulados** | Em média 12% por frame, picos de 2.700, sempre com 0 pipelines em criação. O contador "sem pipeline" soma todo desenho pulado, por qualquer motivo; parte é o shader de raios desligado de propósito (`CS_RaytracingResolve`). Letras das placas entre o que falta | Contadores por motivo no build normal (`dropwhy.rs`): rodar uma sessão e ler as linhas "draws dropped per frame, by why" e "a pipeline whose draws were dropped" |
| 1.3 | **Travada na entrada do mundo (4-6 s)** | O frame em que uns 2.358 pipelines são usados pela primeira vez, mais as cópias do jogo (2,4 GB de cópias, 1,7 milhão de faltas de página) | Ver o que desse frame dá para adiantar ou repartir |
| 1.4 | **~9 mil pipelines "fora" do pacote** | Explicado: o pacote guarda um registro por pipeline real (`merge` junta os de mesmo nome), e vários pipelines do jogo viram o mesmo pipeline real. Com os samplers funcionando, o jogo compilou só 1-12 por sessão | Nada, salvo se uma run mostrar muitos compilados no jogo |
| 1.4b | **Instalação nova: pacote sem os samplers fixos** | A tela preta roda antes da lista de samplers existir, e sua biblioteca não tem nada para comparar. O Preparo desistia: pacote de 59.822 (838 MB) em vez de 74 mil (2,5 GB), e ~1.200 compilados no jogo (travadas de 0,5 a 4,5 s) | Corrigido: o Preparo grava uma biblioteca com os pipelines de comparação no lugar. Falta medir numa instalação nova |
| 1.5 | **Começar o Preparo pelos lentos** | Mediana de 3,8 ms por pipeline, mas 1% passa de 2 s e o pior levou 28-40 s. O fim do Preparo espera esses | Ordenar pela `slow-pipelines.txt` |
| 1.6 | **Espera por pipeline em rajada** | Cada pipeline novo ganha sua própria espera de 500 ms. Uma rajada soma várias (a cena do carro pegando fogo teve 16 frames de 1-2 s com a espera antiga de 2 s) | Limitar a espera total por janela de tempo. O limite de 500 ms é por frame do jogo: no frame de 4,5 s as esperas somaram 8,5 s |
| 1.6b | **Objetos pretos de longe que só aparecem de perto** | Run de 01/12 15:41: o envio de texturas foi cortado 1.868 vezes pelo limite "suave" de RAM (`VICTORY_TEXTURE_RAM_CAPS=1`, padrão vindo do cool_fox): com a RAM livre em 2,9 GB o PC entra em "pressão" e o envio cai para 64 MiB por frame. 2.075 texturas na fila, 61 mil passadas por memória não mapeada. A run-100 já tinha visto isso: o limite deixa as texturas mais atrasadas (58.726 contra 29.900). O limite crítico (commit < 1,5 GB, 16 MiB) continua protegendo contra falta de memória. **Run de 01/12 18:51** (mesmo trajeto, com `RAM_CAPS=0` e `VICTORY_TEXTURE_LOOK_MS=1000`, port do ReVIctory): texturas esperando memória caíram de ~2.700 para 216 (mediana), fps jogando 15,0 → 18,4, frames > 100 ms de 30 para 9 por minuto. **Mas os prédios e placas pretos de longe continuaram** no que o usuário viu | Os dois switches ficam no test-env (ajudaram o desempenho). Verificar depois: virar padrão no launcher; para o preto, `NEUTRAL_ALL_KINDS`/`GONE_NEUTRAL` (SandBar), `TEX_RECHECK` (OP-lite), `VICTORY_MAPPED_CHECK=1` |
| 1.6c | **Letras das placas de trânsito sempre pretas** | Mesmo de perto. Os contadores por motivo mostram que os desenhos pulados são só do construtor de raios: as letras não somem por falta de pipeline. Suspeitas: textura que nunca chega, vista que não é 2D (lê preto), formato ou shader | Ver se o teste do 1.6b muda as letras; perguntar se no Skunk elas aparecem |
| 1.7 | **Cortes de cutscene de 2-3,4 s** | Objetos faltando ou de baixa qualidade, sempre com pouca memória livre e o freio de texturas ligado | Ver item 2 |
| 1.8 | **Os ~28 mil pipelines prontos que o jogo tenta carregar na abertura** | Os métodos 0x1c8/0x218 do dispositivo respondem "não implementado". O jogo então cria cada um pelo caminho normal | Entender esse caminho; pode ajudar no item 1.3 |
| 1.9 | **Remapeamento de páginas** | Ainda gasta muita CPU. A espera pela tabela de páginas (o mutex PHYSICAL) aparece nos cortes | Medir de novo com `POOL_DISCARD=0` |
| 1.10 | **Pular a tela preta depois de uma atualização** | Um motor novo muda o carimbo e roda a tela preta e o Preparo mesmo quando a tradução não mudou | Pular quando o livro existe e a chave da tradução é a mesma |

## 2. Memória

| # | Item | O que se sabe | Próximo passo |
|---|---|---|---|
| 2.1 | **Janelas de 4 MB** | ~3 GB de RAM do PC, sem limite, quase todas presas por slots | Testar `VICTORY_WINDOW_KB=1024`, `WINDOW_TAILS=1`, `WINDOW_COVERED=1` (a documentação fala em 1-2 GB a menos) |
| 2.2 | **Memória sem explicação** | ~1,5 GB no heap padrão, ~1,5 GB em espelhos de buffer, ~2,4 GB de memória de pipeline do driver | Medir de onde vem cada parte |
| 2.3 | **Resizable BAR** | Ligado na BIOS. `VICTORY_WC_BAR=1` deu falhas de luz e flashes brancos: a CPU copia por cima do que os shaders escreveram | Corrigir a ordem das cópias; pode cortar as cópias, o gargalo da CPU |
| 2.3b | **Censo da memória por tipo** | `VICTORY_MEM_CENSUS=1` (desligado por padrão): a cada 5 s, para cada tipo de memória que o jogo pediu (o que a GPU e a CPU podem fazer nela), quantos MB estão vivos e quantos MB por frame as cópias tiram da memória do jogo, mandam para a placa e trazem de volta. O jogo não pede nenhuma memória só de leitura para a GPU | Rodar uma sessão e decidir qual tipo dá para guardar sem cópia |
| 2.3c | **Primeiro censo (01/12 17:17)** | Por frame: ~30 MB lidos da memória do jogo e 31 MB enviados em "nenhuma alocação do jogo", que é onde caem as páginas físicas mapeadas depois (as reservas de 4 GB e 1,8 GB não aparecem com o tipo delas); 24 MB lidos e 22 MB enviados de 185 MB que o jogo pediu **sem acesso da CPU** (proteção 0x1, flags 0x7); 7,7 MB do bloco write-combined de 1,28 GB; quase nada do coerente de 1,6 GB. O retorno aparece como 0 em todos: o gancho não pega o caminho que roda (`WIDE_BACK`/`WIDE_MERGE`) | Marcar o tipo também no mapeamento de páginas físicas; ligar o retorno ao caminho certo; ver quem escreve na memória sem acesso da CPU (se só a placa e o DirectStorage, a cópia dela pode sumir) |
| 2.4 | **Arquivo de paginação maior** | Só como teste local, nunca no release | Teste opcional |

## 3. Desempenho (CPU)

| # | Item | O que se sabe | Próximo passo |
|---|---|---|---|
| 3.1 | **A thread de envio é o gargalo nas cenas pesadas** | Cena a 12 fps (71 ms): a thread de envio trabalha 64-75 ms, dos quais 34 ms são cópias da memória do jogo para a placa (~106 MB por frame, 15 mil pedaços) e 13,5 ms são o retorno do que a placa escreveu (22 MB). A placa fica ~38% parada esperando. `VICTORY_SEND_CHANGED` (mandar só os bytes mudados) existe, mas quebrou a luz e a geometria antes | Dividir as cópias entre threads, ou mandar menos bytes sem o defeito do `SEND_CHANGED`. É o caminho para os 20 fps |
| 3.1b | **Retorno da placa só quando a CPU pode ver** | Pela documentação do console (lida localmente, nada copiado): o que a placa escreve só precisa estar visível para a CPU depois de uma cerca (fence) que a CPU observa, ou de uma espera explícita. Nunca "todo frame". A memória write-combined quase nunca é lida pela CPU, e o bloco de 1,28 GB "banda ótima da GPU obrigatória" é quase certamente só da placa. O título tem no máximo ~13,3 GB de páginas físicas; os 22,4 GB do PC são sobra da porta. Já temos: páginas físicas como seções (sem contar duas vezes os apelidos) e o remapeamento de páginas da GPU | Com o censo em mãos: adiar o retorno até a cerca, ou trazer sob demanda (falta de página no primeiro acesso da CPU), começando pelos tipos write-combined. Cuidado: uma escrita da CPU numa página que a placa escreveu precisa do retorno antes |
| 3.2 | **Regressão do `v_med3`** | A nova forma custa mais na NVIDIA (ef0ab4c) | Medir |
| 3.3 | **LTO completo** | Ligado, nunca medido no jogo | Comparar com o build anterior |
| 3.4 | **Jogo num SSD SATA** | ~550 MB/s; nos cortes o DirectStorage lê ~500 MB/s sem parar | Decisão do usuário: mover para um NVMe |

## 4. Portas do Skunk (GPL-3.0, sempre com crédito)

| # | Item | Para quê | Tamanho |
|---|---|---|---|
| 4.0 | **Consultas de oclusão de verdade (`VICTORY_OCCLUSION=host`, `occlusion.rs`, 551 linhas)** | Hoje toda consulta responde "um milhão de pontos passaram": o jogo acha que tudo está visível e desenha até o que está atrás de paredes. No mesmo interior (01/12) o Skunk fez ~5.000 desenhos por frame e nós 7.700; a thread de envio dele levou 43,7 ms e ficou esperando a placa (94%). Também corrige brilhos e flares (o visor da porta). O Skunk liga por padrão | Médio. A maior aposta de fps que vimos |
| 4.0b | Outras chaves que o Skunk liga e nós não temos | `HEAP_SYNC_AT_SUBMIT`, `HELPER_PRIORITY`, `PASSES_HOT`, `SOFT_VIEWS=copies`, `TABLED_REREAD`, `SHOW_NEW_LATER`, `PRELUDE_UPLOADS`, `PRELOAD_AT_START`, `TEXSPK_PASS_MS=8`, `GUARD_HOT=0`, `POOL_SMALL=0`, `QUEUE_HOST_TEXTURES=0`. E com valor diferente: `JOIN_COPIES=1` (nosso 0), `CARD_AWAKE=1` (nosso 0), `EARLY_DEPTH=1` | Lidas em 01/12: `TEXSPK_PASS_MS=8` limita o tempo do passe de texturas por frame (o Skunk mediu 39,4 → 47,0 fps numa RTX 4090); `PASSES_HOT` deixa as threads de ajuda acordadas no começo (pior frame 525 → 145 ms); `HEAP_SYNC_AT_SUBMIT` adianta a leitura das tabelas do jogo para a chamada de envio; `QUEUE_HOST_TEXTURES=0` tira da fila vistas que o jogo reescreve todo frame (58 mil de 90 mil slots sem trabalho numa cutscene); `SHOW_NEW_LATER` evita perder o dispositivo com a reserva de texturas; `PRELUDE_UPLOADS` e `TABLED_REREAD` atacam a textura que aparece um frame atrasada. O Skunk também corta a 64 MiB sob pressão, e mesmo assim mostra o hot rod com a textura certa |

| 4.1 | 3 chaves de streaming no padrão: `TEXTURE_LANDED`, `TEXTURE_MINLOD`, `PARTIAL_RECHECK_FRAMES=8` | Hoje só no `test-env.txt` do usuário | Pequeno |
| 4.2 | `VICTORY_DSTORAGE_BOOST` | Prioridade normal para o disco quando a leitura acumula; pode ajudar a cidade de carro (o Skunk roda com ela desligada) | Uma chave, um teste |
| 4.3 | `LDS_LOOP_ATOMICS` | Quadrados de céu limpo nas nuvens depois de um corte de câmera | Tradutor, refaz o Preparo. Antes, dividir o `lower.rs` (item 6.1) |
| 4.4 | `LDS_BOUNDS`, extensão de sinal do SDWA | Correções menores do tradutor | Tradutor |
| 4.5 | Busca de profundidade da luz difusa (`Role::Resolve`) | A estimativa de luz pode funcionar em mais cenas | Médio |
| 4.6 | `VICTORY_AMBIENT_ONCE` | Outra parte da estimativa de luz do Skunk | Médio |
| 4.7 | Presets por placa, saída 1440p, oclusão pelo host, vistas leves | Configuração automática para cada placa | Médio a grande |
| 4.8 | A semente e o primeiro início do Skunk | Primeira vez sem a tela preta | **Decisão do usuário**: a regra atual proíbe distribuir a semente |
| 4.9 | **Skunk de 01/12 (novo, só visto nos exes, sem código-fonte aqui)** | Lido como texto em 01/12, sem rodar. O código-fonte local é de 30/11: para portar, baixar a versão nova (com o OK do usuário). O que serve: **`WARM_BACKGROUND`** (pipelines conhecidos feitos durante o jogo, os mais usados primeiro, um processo de prioridade baixa por vez, só com fps/RAM/VRAM sobrando: `DELAY_S`, `MIN_FPS`, `MIN_RAM_MB`, `MAX_VRAM_PCT`; casa com a opção "Pular a preparação"); **`CLASS_B`** (blocos que só a placa escreve ficam nela); **`EXACT_WRITES`** (escritas de shader no menor limite conhecido, além do GPU_RO_SKIP); **`SUBMIT_SPLIT`** (thread própria de envio; pede `RELAY=2`, `RELAY_COPY=1`); `CARD_BATCH`, `LAND_FAST`, `LAZY_NARROW`/`LAZY_CHECK`, `RELEASE_BATCH`, `TABLE_BATCH`/`TABLE_SAME`, `REGION_EPOCH`, `ASK_NEGATIVE`, `ROOM_REAL` (sem espaço para texturas pela memória real da placa); aviso do `TdrLevel` do Windows. O `skunk(1).exe` do mesmo dia quase não muda o motor (menu, MFG Unlocker de terceiro: não trazer). O `skunk (12).exe` (22:58) tem o mesmo motor do de 20:15 e traz uma **aba de depuração no F1** (pausar, avançar 1 ou N quadros, câmera lenta, percorrer os desenhos do quadro com shaders e texturas, colorir ou desligar desenhos, trocar texturas e personagens, e um "salvar tudo para revisão" com lista de desenhos, texturas, VRAM, últimas 500 linhas do log e captura; precisa de `VICTORY_DEBUG_SERVER=1`), o menu F1 por abas (desempenho, texturas/VRAM, luz e efeitos, ray tracing) e presets para placas de 8 GB (RTX 4060/5060). A aba de depuração ajudaria muito a achar o chão preto da AMD com o testador. **Recebido em 01/12 (Downloads):** `skunk_gpu.zip` (o `victory-gpu` do Skunk de 01/12 23:15, só esse crate; tem `pipeline/background.rs`, o portão do `WARM_BACKGROUND`), `ring3-upload.zip` (5 experimentos com patch e notas: `uma-classb`, `launch-1`, `ring-1`, `ring2-rebar` — conclui que não dá —, `ring3-upload`; todos "the game was NOT run") e `uma-solid.patch` (`REFRESH_DEFER`, `WC_LOADS`, `REFRESH_GAP_KB`, desligados; não aplica direto: depende de módulos que não temos). Primeiro a portar: o `WARM_BACKGROUND`, com a opção de pular a preparação. Falta o resto do código da mesma versão (`apps/victory`, `victory-shader`, `victory-hle`) e um log do Skunk com as chaves ligadas | Grande; um de cada vez, medindo |

## 5. Outros forks (portar o que serve)

- **mandy (Leonida Continued):** seções de 16 MiB, cortes na thread de envio, `BATCH_SCRATCH_POOL`.
- **DexNom:** a máscara wave64 por movimentos escalares.
- **Upstream:** os commits `4a53da72` e `e815cef2`.
- **whiplash:** uma estimativa de luz ambiente bem maior (~6.500 linhas contra as nossas ~775). Só leitura até agora.
- **AMD:** procurar um fork que tenha adaptado bem a porta para AMD.
- **SandBar / OP-lite / ReVIctory (lidos em 01/12):**
  - `VICTORY_GPU_RO_SKIP=1` **portado** (desligado por padrão): as views deixam de fora a memória que o jogo marcou só-leitura para a GPU. No SandBar: +16% de fps numa RTX 3080, presa no processador. Falta medir aqui.
  - `VICTORY_TEXTURE_LOOK_MS` **portado** (ReVIctory), ver 1.6b.
  - Ainda por portar: `NEUTRAL_ALL_KINDS`/`GONE_NEUTRAL`, `ALLOCATOR_TRIM`, o `!reserved` dos níveis sob demanda (SandBar); `BAKE_PICKS`, `DSTORAGE_WAKE=one` (ReVIctory); `TAKE_BLOCKS`, filtro de croma da luz ambiente, mimalloc (OP-lite).
  - Só teste, sem port: `VICTORY_PROBE_RAYS=1` (o verde-limão?), `DSTORAGE_OLDEST_FIRST=1`, `SUBMIT_FRAMES=2`/`SUBMIT_DEPTH=128`, `STAGING_REST_MS=250`, `LIST_POOL_IDLE_S=10`.
  - Seis opções que o launcher passa e o motor não lê mais: `BACK_OWN_VIEW`, `COPY_PLAIN`, `MIRROR_FAST`, `QUEUE2`, `INDIRECT_GATHER`, `GATHER_DISPATCH`.

## 6. Código e manutenção

| # | Item | O que se sabe |
|---|---|---|
| 6.1 | **Dividir o `lower.rs`** | 633 KB de um limite de 640 KB (xtask). A próxima porta no tradutor pode não caber |
| 6.2 | Apagar as chaves sem ganho | ~13 chaves (CLEAN_STAMP, LIST_BATCH, THIN…) |
| 6.3 | `rustfmt` no repositório | Mexeria em ~4.400 lugares |
| 6.4 | Clippy | 17 avisos restantes |

## 7. Visual

- Manchas verde-vivo nas árvores e no mato de longe (ilhas, 01/12) e um carro verde-limão: suspeita de luz das sondas, parente do brilho violeta que o `VICTORY_PROBE_RAYS=1` corrigiu. Não parece textura.
- Carros com lataria e pneus prateados e lisos: textura que não chegou (a textura neutra cinza com o brilho do material). Ver o item 1.6b.
- Sombra cinza e sem cor (folhas pretas com borda branca): sem os raios a luz rebatida é a nossa estimativa chapada. Ver os itens 4.5 e 4.6 e o fork whiplash.
- Os quadrados escuros da água perto de itens de missão (aparecem até no Skunk).
- Pele e roupas brilhantes demais (comparação com um build antigo pendente).
- O aviso "texture changed after upload" (~200 por sessão).
- Traçado de raios real com `VICTORY_BVH_BUILDER=1`: ~40 ms de placa por frame, bugs abertos.

## 8. AMD

- A correção do modo fino (thin) para o FSR 3.1 e o DLSS.
- A chave do cache de shaders não tem a largura de onda da placa: trocar de placa pode servir a tradução errada.
- Esperar os relatos de quem tem placa AMD (aqui não há uma para testar).
- **Chão preto na AMD (RX 9060 XT e 9070):** a 713cbf8 desliga a ativação de raios na AMD e o
  chão **continua preto** (log de 01/12 21:46 com `ACTIVATE_RAYS=0` aplicado): não era a causa. O
  mesmo amigo jogou d793db2 e 6245fcd (27-29/11), antes do port do Skunk; falta saber se já via
  o chão preto lá. Testes pedidos, um por vez no `test-env.txt` dele: (1) `TEXTURE_MINLOD=0` e
  `TEXTURE_LANDED=0`; (2) `AMBIENT=0` e `AMBIENT_SPECULAR=0`; (3) o zip f19c05c. Se nada mudar,
  comparar com os forks AMD (victory-amd, 7900XTX, Belobug). A chave da 713cbf8 fica (não piora).
- **02/12:** um usuário AMD jogou a **d793db2 (27/11) sem o chão preto**. A causa está nos 70
  commits até a 713cbf8. Teste enviado (`share\AMD-teste-chao-preto.txt`): todas as chaves novas
  desligadas de uma vez (geometria, tradutor, texturas), depois metade por metade. Primeiro
  suspeito: `MESH_ONE_DIM` (f3c09c7/3f3275f, o terreno). Se nada mudar: bisect com builds
  intermediárias, só dos commits de motor e tradutor (~25, ~5 builds).

## 9. Launcher

- Um download só: o motor dentro do launcher.
- A chave de vista preguiçosa (espera o OK do usuário).
- O logo "opti VI city" (parado).
- Cantos arredondados e arrastar a janela do overlay.
- Apagar os logs de diagnóstico antigos sozinho (a pasta `logs\diag` chega a centenas de MB).

## 10. Release

- Enviar os commits locais ao GitHub (só com o OK do usuário).
- Um release novo com o processo de sempre: build sem caminhos pessoais (`--remap-path-prefix`,
  `--target-dir target-share`), procurar caminhos pessoais nos exes, xtask policy, testes e
  verificação do Defender no zip.

## 11. Planos grandes

- **Revisão a partir do SDK:** refazer cada área (memória, DirectStorage, pools de página,
  pipelines, apresentação) pelo que a documentação promete, em vez de herdar gambiarras.
- **Nomes próprios (PORT-NOT-CITY):** trocar os nomes que apontam para outras portas,
  mantendo os créditos e as licenças.

---

## Feito (registro)

- **2026-12-01, 887e28a:** a tela preta termina 15 s depois que o jogo para de criar pipelines
  novos, sem esperar a compilação, e não espera pipeline nos desenhos. Estimativa de disco do
  pacote em ~30 KB por pipeline. Texto do teste limpo.
- **2026-12-01, 3de2cbc:** do Skunk: correções do tradutor para a água (a luz da água volta por
  padrão), estimativa de reflexo (vidro), ativação de raios das sondas, espera de 500 ms e 12
  chaves no padrão do launcher. Cenas pesadas ~10% mais rápidas, freio de texturas em 3% do tempo.
- **2026-12-01, 6b3b421:** samplers fixos vindos da biblioteca e do pacote (a pasta do cache é
  nomeada antes do dispositivo); detecção do mundo em 1 s; contador sem total.
- **2026-12-01, eb09b0c:** Preparo com mais processos e menos reinícios (26 → 22 min, e 11 min
  com o cache do driver aquecido).
