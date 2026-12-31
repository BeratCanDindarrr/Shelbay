"""Run a bounded design review through Shelbay, keeping the transcript local."""

import argparse
from pathlib import Path
import sys
import tempfile
import time

from shelbay import ROOT, Shelbay

TOPIC = ("Shelbay Windows terminalinde Codex ve Gemini birlikte çalışacak. Mevcut özellikler "
         "proje bazlı kuyruk, tek ön koşul, dosya rezervasyonu, Git çalışma kopyaları ve "
         "kullanıcı onaylı taslaklar. Maestro ve benzeri ajan orkestrasyon sistemlerinden "
         "hangi mekanizmaları almalıyız? Bağımsız bir tasarım öner. Görev sahipliği, mesajlaşma, "
         "çakışmalar, doğrulama, ilk sürüm ve üç kabul testini belirt.")
RULES = ("Türkçe, en çok 350 kelime. Araç, dosya, komut veya ağ kullanma. Diğer modelin "
         "yanıtını arama. Doğrulanmamış ürün iddialarını varsayım olarak işaretle.\n\n")


def council(client, task, both, file, timeout=300):
    providers = ["Antigravity", "Codex"] if both else ["Antigravity"]
    pending = {}
    answers = {}
    errors = {}
    for provider in providers:
        try:
            job = client.call("review", provider=provider, task=RULES + task, window=False)
            pending[job["queue"]] = provider
        except RuntimeError as exc:
            errors[provider] = str(exc)

    deadline = time.monotonic() + timeout
    while pending and time.monotonic() < deadline:
        state = client.call("list")
        for item in state["pending"]:
            if item["queue"] in pending and item["failed"]:
                errors[pending.pop(item["queue"])] = item["reason"]
        for row in state["sessions"]:
            provider = pending.get(row["queue"])
            if not provider:
                continue
            if row["provider"] != provider:
                raise RuntimeError("Sağlayıcı ve görev eşleşmedi")
            if row["alert"] or row["question"]:
                errors[provider] = f"#{row['id']} soru veya izin bekliyor. Shelbay'i kontrol et."
            elif row["ended"]:
                result = client.call("result", id=row["id"])
                text = result["text"].strip()
                if result["code"] != 0 or not text or len(result["text"]) >= 8000:
                    errors[provider] = f"Tam yanıt alınamadı. {text[-240:]}"
                else:
                    answers[provider] = row["id"], text
            else:
                continue
            pending.pop(row["queue"])
        if pending:
            time.sleep(.25)
    for provider in pending.values():
        errors[provider] = "Süre doldu. Açık iş sonlandırılmadı."

    # Publish only after the independent round. No output becomes another agent's prompt.
    file.write(f"# Shelbay · Bağımsız öneriler\n\n{task}\n")
    for provider in providers:
        label = "Gemini" if provider == "Antigravity" else provider
        if provider in answers:
            sid, text = answers[provider]
            file.write(f"\n## {label} · #{sid}\n\n{text}\n")
        else:
            file.write(f"\n## {label} · Eksik\n\n{errors[provider]}\n")
    if both and not errors:
        file.write("\n## Karşılaştırma\n\n- [ ] Ortak önerileri ayır\n- [ ] Çelişkileri testlerle çöz\n"
                   "- [ ] İlk işi, sahibini ve kabul koşulunu seç\n")
    return errors


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--task", default=TOPIC)
    parser.add_argument("--both", action="store_true", help="Gemini ve Codex'e aynı soruyu gönder")
    args = parser.parse_args()
    if not args.task.strip() or len((RULES + args.task).encode()) > 16384:
        parser.error("Boş veya çok uzun soru")
    local = ROOT / "ShelbayTemp" / "Agents"
    for folder in (local.parent, local):
        folder.mkdir(exist_ok=True)
        if folder.resolve() != folder:
            raise ValueError("Proje dışındaki klasöre kayıt yapılamaz")
    client = Shelbay(ROOT / "Shelbay.exe", ROOT)
    try:
        with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=local,
                                         prefix="council-", suffix=".md", delete=False) as file:
            errors = council(client, args.task, args.both, file)
        if not errors:
            print(Path(file.name).read_text(encoding="utf-8"))
        print(Path(file.name).relative_to(ROOT).as_posix(), flush=True)
        if errors:
            raise RuntimeError("\n".join(f"{p} · {reason}" for p, reason in errors.items()))
    finally:
        client.close_if_idle()


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, ValueError) as exc:
        sys.exit(str(exc))
