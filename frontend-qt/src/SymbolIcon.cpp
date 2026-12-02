#include "SymbolIcon.hpp"

#include <QFile>
#include <QGuiApplication>
#include <QIconEngine>
#include <QPainter>
#include <QPalette>
#include <QPixmap>
#include <QSvgRenderer>

namespace {

// Draws an SVG whose `currentColor` is the palette's text colour for the icon's mode, so icons
// follow light and dark appearance and grey out when disabled.
class SymbolEngine final : public QIconEngine
{
public:
    explicit SymbolEngine(QByteArray svg)
        : m_svg(std::move(svg))
    {
    }

    void paint(QPainter* painter, const QRect& rect, QIcon::Mode mode, QIcon::State) override
    {
        QSvgRenderer renderer(tinted(mode));
        renderer.render(painter, fit(renderer, rect));
    }

    QPixmap pixmap(const QSize& size, QIcon::Mode mode, QIcon::State state) override
    {
        return scaledPixmap(size, mode, state, 1.0);
    }

    QPixmap scaledPixmap(const QSize& size, QIcon::Mode mode, QIcon::State, qreal scale) override
    {
        QPixmap pixmap(size * scale);
        pixmap.fill(Qt::transparent);
        {
            QPainter painter(&pixmap);
            painter.setRenderHint(QPainter::Antialiasing);
            QSvgRenderer renderer(tinted(mode));
            renderer.render(&painter, fit(renderer, QRect(QPoint(), pixmap.size())));
        }
        pixmap.setDevicePixelRatio(scale);
        return pixmap;
    }

    QSize actualSize(const QSize& size, QIcon::Mode, QIcon::State) override { return size; }
    QIconEngine* clone() const override { return new SymbolEngine(m_svg); }
    QString key() const override { return QStringLiteral("mishmesh-symbol"); }

private:
    QByteArray tinted(QIcon::Mode mode) const
    {
        const QPalette palette = QGuiApplication::palette();
        const QColor color = mode == QIcon::Disabled ? palette.color(QPalette::Disabled, QPalette::WindowText)
            : mode == QIcon::Selected                ? palette.color(QPalette::HighlightedText)
                                                     : palette.color(QPalette::WindowText);
        QByteArray svg = m_svg;
        svg.replace("currentColor", color.name(QColor::HexRgb).toLatin1());
        if (color.alpha() < 255)
            svg.replace("<svg", QByteArrayLiteral("<svg opacity=\"") + QByteArray::number(color.alphaF()) + "\"");
        return svg;
    }

    // The icon's square viewBox centred in `rect`.
    static QRectF fit(const QSvgRenderer& renderer, const QRect& rect)
    {
        QSizeF size = renderer.defaultSize();
        size.scale(rect.size(), Qt::KeepAspectRatio);
        return QRectF(QPointF(rect.center()) - QPointF(size.width(), size.height()) / 2 + QPointF(0.5, 0.5), size);
    }

    QByteArray m_svg;
};

} // namespace

namespace symbolicon {

QIcon icon(const QString& name)
{
    QFile file(QStringLiteral(":/icons/%1.svg").arg(name));
    if (!file.open(QIODevice::ReadOnly))
        return {};
    return QIcon(new SymbolEngine(file.readAll()));
}

} // namespace symbolicon
