"""Generate fictional originals for the local extraction example."""

from io import BytesIO
from pathlib import Path
import sys

from reportlab.lib.colors import HexColor
from reportlab.pdfgen.canvas import Canvas


def receipt(screen):
    width, height = (384, 512) if screen else (432, 516)
    stream = BytesIO()
    doc = Canvas(stream, pagesize=(width, height), invariant=1, pageCompression=1)
    doc.setTitle("Example payment • 17 December 2026")
    doc.setAuthor("Synthetic documents")
    dark, muted, faint = "#14243A", "#506373", "#768392"
    blue, teal, rule = "#1254C6", "#08735F", "#DAE0E7"
    margin = 25 if screen else 30
    edge = width - margin

    def label(x, y, value, size=13, color=dark, font="Helvetica", align="left"):
        doc.setFillColor(HexColor(color))
        doc.setFont(font, size)
        draw = {"left": doc.drawString, "right": doc.drawRightString, "center": doc.drawCentredString}
        draw[align](x, height - y, value)

    def line(y):
        doc.setLineWidth(0.7)
        doc.setStrokeColor(HexColor(rule))
        doc.line(margin, height - y, edge, height - y)

    def check(x, y, radius):
        doc.setFillColor(HexColor("#D7F6EB"))
        doc.circle(x, height - y, radius, stroke=0, fill=1)
        doc.setStrokeColor(HexColor(teal))
        doc.setLineWidth(radius / 6)
        doc.setLineCap(1)
        doc.setLineJoin(1)
        tick = doc.beginPath()
        tick.moveTo(x - radius * 0.41, height - y)
        tick.lineTo(x - radius * 0.1, height - y - radius * 0.3)
        tick.lineTo(x + radius * 0.44, height - y + radius * 0.34)
        doc.drawPath(tick)

    def pair(y, key, value, size=14, font="Helvetica"):
        label(margin, y, key, color=muted)
        label(edge, y, value, size, dark, font, "right")

    if screen:
        doc.setFillColor(HexColor("#EAF8F2"))
        doc.rect(0, height - 177, width, 177, fill=1, stroke=0)
        check(width / 2, 42, 21)
        label(width / 2, 88, "Money sent", 16, teal, "Helvetica-Bold", "center")
        label(width / 2, 127, "EGP 5,000.00", 30, dark, "Helvetica-Bold", "center")
        label(width / 2, 151, "17 Dec 2026, 9:48 pm", 13, muted, align="center")
        label(margin, 212, "Transaction details", 17, dark, "Helvetica-Bold")
        pair(249, "Sent to", "Ahmed", 16, "Helvetica-Bold")
        pair(277, "Mobile wallet", "•••• 9071")
        pair(305, "Note", "Materials / East")
        line(330)
        pair(361, "From", "Maya Hassan")
        pair(390, "Transfer fee", "EGP 0.00")
        pair(419, "Reference", "FT-261217-08364", 13, "Courier")
        line(447)
        label(width / 2, 481, "Sample payment • No money was transferred", 12, muted, align="center")
    else:
        doc.setFillColor(HexColor(blue))
        doc.rect(0, height - 4, width, 4, stroke=0, fill=1)
        for i, color in enumerate([blue, "#4D97EB", "#55C9CB"]):
            doc.setStrokeColor(HexColor(color))
            doc.setLineWidth(4.3)
            doc.setLineCap(1)
            y = height - 31 - i * 6.3
            doc.bezier(margin + 1, y - 4, margin + 10, y + 6, margin + 14, y - 10, margin + 23, y + 1)
        label(margin + 33, 47, "Bayline", 22, dark, "Helvetica-Bold")
        label(edge, 44, "BUSINESS BANKING", 10, muted, "Helvetica-Bold", "right")
        line(67)
        label(margin, 104, "Transfer receipt", 24, dark, "Helvetica-Bold")
        label(margin, 127, "17 December 2026 at 21:48 EET", 13, muted)
        check(edge - 48, 96, 10)
        label(edge, 101, "Sent", 14, teal, "Helvetica-Bold", "right")

        label(margin, 171, "From", 12, muted)
        label(edge, 171, "To", 12, muted, align="right")
        label(margin, 195, "Maya Hassan", 17, dark, "Helvetica-Bold")
        label(edge, 195, "Ahmed", 17, dark, "Helvetica-Bold", "right")
        label(margin, 215, "Business •• 1842", 12, muted)
        label(edge, 215, "Wallet •• 9071", 12, muted, align="right")
        doc.setLineWidth(1.3)
        doc.setStrokeColor(HexColor(faint))
        mid, y = width / 2, height - 191
        doc.lines([(mid - 10, y, mid + 10, y), (mid + 5, y + 5, mid + 10, y), (mid + 5, y - 5, mid + 10, y)])
        line(242)
        pair(278, "Amount sent", "EGP 5,000.00", 21, "Helvetica-Bold")
        pair(309, "Transfer fee", "EGP 0.00")
        pair(340, "Payment note", "Materials / East")
        pair(371, "Method", "Instant transfer")
        pair(402, "Transaction ID", "FT-261217-08364", 14, "Courier")
        line(430)
        label(margin, 456, "This electronic receipt does not require a signature.", 12, muted)
        label(margin, 490, "SAMPLE   /   Fictional provider. No money was transferred.", 10, faint)
        label(edge, 490, "1 / 1", 10, faint, align="right")
    doc.showPage()
    doc.save()
    return stream.getvalue()


def sample(kind, dest):
    if kind == "pdf":
        dest.write_bytes(receipt(False))
    elif kind == "image":
        import pypdfium2 as pdf

        with pdf.PdfDocument(receipt(True)) as document:
            page = document[0]
            bitmap = page.render(scale=3)
            bitmap.to_pil().save(dest, format="PNG")
            bitmap.close()
            page.close()
    else:
        raise ValueError("Unknown format")


if __name__ == "__main__":
    sample(sys.argv[1], Path(sys.argv[2]))
