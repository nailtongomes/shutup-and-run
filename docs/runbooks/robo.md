# Publicar, repetir e corrigir um robô

[Runbooks](README.md)

**Quando:** o servidor já está no monitor e você quer pôr um robô para trabalhar nele.

## Rodar uma vez

1. No cartão do servidor, **Preparar imagem** com a versão do robô (`ghcr.io/voce/robo:1.0`). Espere ficar pronta.
2. Clique em **Empurrar tarefa** e preencha:
   - a imagem;
   - `job_key`: um nome único desta execução, como `nota-1001`. Com `{run}` (`nota-{run}`), cada envio é novo;
   - `env`: as variáveis. Dê nome ao robô com `COMPUTERNAME`;
   - o tempo limite.
3. Clique em **Conferir antes**, depois em **Empurrar**.
4. Abra o **Log** da tarefa para acompanhar.

Senhas ficam em **Valores**: salve `PORTAL_SENHA` lá e escreva `{{kv.PORTAL_SENHA}}` no `env`.

## Fazer voltar sozinho

| Quero | No formulário de envio |
| --- | --- |
| Rodar de novo alguns minutos depois de cada execução | **+ Repetir**, com o intervalo em `after_secs` (segundos) |
| Rodar em horários marcados | **+ Agendar (cron)**; por exemplo `0 22 * * 1-5`, de segunda a sexta às 22:00 |

A página mostra os próximos horários no relógio do servidor. Muitos servidores estão em UTC: confira antes de enviar.

## Mudar sem parar

1. Em **Repetições**, clique em **Editar** na linha do robô. A primeira aba tem horário e cliente; a segunda, **Imagem, comando e variáveis**.
2. Mude a imagem, o comando, os limites ou uma variável. Só o que você mudar é enviado.
3. Escolha se vale na próxima execução ou agora.

Para segurar um robô por um tempo, use **Pausar** na mesma linha: por 1 hora, 4 horas, até amanhã ou até você retomar.

Mudou uma senha em **Valores**? A repetição continua com a antiga: em **Editar**, ponha `{{kv.NOME}}` no lugar do valor.

## Publicar uma versão nova

1. Envie a imagem ao registry com uma **tag nova** (`:1.1`).
2. No servidor, **Preparar imagem** com ela.
3. Na repetição, **Editar** e troque a imagem.

Para voltar atrás, faça o mesmo com a tag anterior.

## Parar

| Quero | Use |
| --- | --- |
| Encerrar só esta execução | **Cancelar** na tarefa. A repetição volta depois do intervalo. |
| Encerrar de vez | **Parar repetição** |
| Iniciar já, sem esperar o intervalo | **Iniciar agora** |
| Nada novo começa no servidor | **Pausar servidor**; depois, **Retomar servidor** |

## Se falhar

| O que aparece | Faça |
| --- | --- |
| `IMAGE_NOT_PRESENT` | Prepare a imagem no servidor. |
| `403`, imagem não permitida | Acrescente a imagem à [lista permitida](../COMMANDS.pt-BR.md#servidor-linux). |
| `429` `no_slots` | O servidor está cheio. Espere, use outro, ou aumente as vagas. |
| `CONCURRENCY_KEY_BUSY` | Já há tarefas demais com a mesma chave. Espere uma terminar. |
| A tarefa responde `200` e não roda | Essa `job_key` já rodou ali. Use outra, ou `{run}`. |
| Terminou com falha | [Um robô falhou](robo-falhou.md) |

Por API ou n8n: [a API em resumo](../API.pt-BR.md) e [os exemplos](../../examples/README.md).
