# Instruções para IAs neste repositório

- Leia `docs/asset-policy.md` antes de tudo: nada do jogo nem material proprietário entra no repositório.
- Para mexer no **launcher** (visual, preload, perfil por placa, pacote), siga `docs/ADAPTAR-O-LAUNCHER.md`.
  O visual tem um padrão (pílula branca que vira barra de carregamento, cartão escuro de configurações,
  fundo de pôr do sol): mantenha-o.
- Para o **motor**, `docs/architecture.md`, `docs/findings.md` e `docs/bug-journal.md`.
- Compilar: `cargo build --release --locked -p victory -p opti-vicity`. Testar: `cargo test --release -p opti-vicity`.
- Mude uma coisa por vez e meça no mesmo save e trajeto antes de concluir que algo melhorou.
