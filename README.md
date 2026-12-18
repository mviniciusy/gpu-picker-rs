# GPU Picker

Escolher qual placa de vídeo cada programa usa no Windows 11 exige abrir *Configurações > Sistema > Vídeo > Gráficos* e caçar executáveis pasta por pasta. O GPU Picker junta seus aplicativos instalados e abertos numa lista só e grava a preferência direto no registro do usuário, sem pedir administrador e sem acesso à rede.

A versão 2 também traz um monitor no estilo do Gerenciador de Tarefas: uso da GPU, VRAM, quanto cada app está ocupando e os sensores da placa (clock, voltagem, potência, ventoinha e temperatura).

## Download

Baixe o `GpuPicker.exe` na página de [Releases](https://github.com/mviniciusy/gpu-picker-rs/releases/latest) e abra. Não tem instalador nem dependências; funciona no Windows 10 e 11 (64 bits).

## Leve de propósito

É um único `GpuPicker.exe` de ~550 KB, escrito em Rust com Win32 puro. Não precisa de runtime instalado. A janela é desenhada pela CPU (GDI), então o app praticamente não ocupa VRAM: ele não disputa a placa com o que você está medindo.

| | v1 (C#/WPF) | v2 (Rust/Win32) |
|---|---|---|
| Executável | 230 KB + .NET 8 (ou 69 MB) | ~550 KB, sem dependências |
| Memória privada | ~121 MB | ~18 MB |
| VRAM do próprio app | ~28 MB | ~0 MB |
| CPU minimizado | — | 0 (a coleta para) |

## Aba Aplicativos

- Busca por nome ou caminho (`Ctrl+F`, `Esc` limpa) e filtros: Em execução, Usando GPU, Configurados e por preferência.
- Cada app mostra quanta VRAM e GPU está usando agora e em qual placa ele está **de fato** rodando. Se for diferente da preferência escolhida, aparece o aviso "reabra o app".
- Qualquer `.exe` ou `.lnk` que ficar de fora pode ser arrastado para a janela.
- **Exportar/Importar** salva e restaura as preferências num `.reg`, que também abre no Editor do Registro.
- Um aviso aparece quando a VRAM passa de 90%.

Com uma GPU só, os botões mostram **Automático**, **Economia** e **Alto desempenho**, e as escolhas ficam salvas para quando a segunda placa entrar. Com duas placas, os rótulos viram o nome curto de cada uma (ex.: `GTX 1660 SUPER`, `RX 7600`).

## Aba Monitor

- Gráficos de 60 s de utilização e memória dedicada, mais as engines (3D, Cópia, Codec de vídeo, Computação).
- Sensores de placas AMD pelo ADL, a biblioteca que vem com o driver: clock da GPU e da VRAM, limite de clock, voltagem, potência da placa, ventoinha e temperaturas (borda, hotspot e VRAM). Em placas de outras marcas, essa parte fica indisponível por enquanto.
- Tabela de processos usando a GPU, agrupados por executável.

Os números de uso e memória vêm dos mesmos contadores do Gerenciador de Tarefas (PDH, `GPU Engine`, `GPU Process Memory` e `GPU Adapter Memory`), lidos pelos nomes em inglês para funcionar no Windows em português. A coleta roda uma vez por segundo numa thread separada e para quando a janela é minimizada.

## Como o registro funciona

```text
HKEY_CURRENT_USER\Software\Microsoft\DirectX\UserGpuPreferences
```

Cada valor tem o caminho completo do `.exe` como nome e `GpuPreference=1;` (economia) ou `GpuPreference=2;` (alto desempenho) como conteúdo. Voltar para **Automático** apaga a entrada quando não sobra mais nada nela. Sinalizadores que o Windows grava no mesmo valor, como `AppStatus=0;` ou `AutoHDREnable=0;`, são preservados. A mudança vale na próxima vez que o app abrir.

## Compilar

Sem Visual Studio: usa o Rust `gnullvm` com o LLVM-MinGW.

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnullvm
winget install MartinStorsjo.LLVM-MinGW.UCRT --scope machine
cargo build --release
```

Se o winget instalar o LLVM-MinGW em outra pasta, ajuste os caminhos em `.cargo/config.toml`. O `build.rs` embute o ícone, o manifesto (controles v6, DPI por monitor) e as informações de versão.

`GpuPicker.exe --diag > diag.txt` testa DXGI, PDH, ADL e a descoberta de apps sem abrir a janela.

## Estrutura

```text
src/
├── main.rs        # entrada e modo --diag
├── ui.rs          # janela, abas, lista, monitor, eventos
├── gfx.rs         # tema e desenho em GDI (texto, cartões, gráficos)
├── gpu.rs         # GPUs via DXGI (IDXGIFactory6)
├── perf.rs        # contadores PDH de GPU
├── adl.rs         # sensores AMD (atiadlxx.dll, carregada só se existir)
├── sampler.rs     # thread de coleta (1 s, para quando minimizado)
├── reg.rs         # UserGpuPreferences + backup .reg
├── discovery.rs   # Menu Iniciar, Área de Trabalho, registro, janelas abertas
├── shortcuts.rs   # atalhos .lnk via IShellLinkW
├── icons.rs       # ícones no tamanho exato da tela
├── model.rs       # tipos compartilhados
└── util.rs        # strings, caminhos, formatação pt-BR
```

Esta é a versão 2, reescrita do zero. A versão 1 (C#/WPF) foi descontinuada.
