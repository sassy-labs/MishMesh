#include "ElementIcon.hpp"

#include <QApplication>
#include <QIconEngine>
#include <QPainter>
#include <QPainterPath>
#include <QPalette>

namespace elementicon {
namespace {

class Engine final : public QIconEngine
{
public:
    explicit Engine(Kind kind)
        : m_kind(kind)
    {
    }

    QIconEngine* clone() const override { return new Engine(m_kind); }

    QPixmap pixmap(const QSize& size, QIcon::Mode mode, QIcon::State state) override
    {
        return scaledPixmap(size, mode, state, 1.0);
    }

    QPixmap scaledPixmap(const QSize& size, QIcon::Mode mode, QIcon::State state, qreal scale) override
    {
        QPixmap pixmap(size * scale);
        pixmap.setDevicePixelRatio(scale);
        pixmap.fill(Qt::transparent);
        QPainter painter(&pixmap);
        paint(&painter, QRect(QPoint(), size), mode, state);
        return pixmap;
    }

    void paint(QPainter* painter, const QRect& rect, QIcon::Mode mode, QIcon::State) override
    {
        QColor color = QApplication::palette().color(QPalette::WindowText);
        if (mode == QIcon::Disabled)
            color.setAlphaF(0.3f);
        QColor faint = color;
        faint.setAlphaF(color.alphaF() * 0.45f);

        painter->save();
        painter->setRenderHint(QPainter::Antialiasing);
        // A cube in a 16 unit box: the front face and the back face's visible corner.
        const qreal unit = qMin(rect.width(), rect.height()) / 16.0;
        painter->translate(rect.center().x() - 8 * unit, rect.center().y() - 8 * unit);
        painter->scale(unit, unit);
        const QPointF front[4] = {{2, 5.5}, {10.5, 5.5}, {10.5, 14}, {2, 14}};
        const QPointF back[4] = {{5.5, 2}, {14, 2}, {14, 10.5}, {5.5, 10.5}};

        QPainterPath outline;
        outline.addPolygon(QPolygonF({front[0], front[1], front[2], front[3], front[0]}));
        for (const auto& [a, b] : {std::pair{front[0], back[0]}, std::pair{front[1], back[1]},
                                   std::pair{front[2], back[2]}, std::pair{back[0], back[1]},
                                   std::pair{back[1], back[2]}}) {
            outline.moveTo(a);
            outline.lineTo(b);
        }

        if (m_kind == Face) {
            painter->setPen(Qt::NoPen);
            painter->setBrush(color);
            painter->drawPolygon(front, 4);
        }
        painter->setPen(QPen(m_kind == Point ? color : faint, 1.0));
        painter->setBrush(Qt::NoBrush);
        painter->drawPath(outline);
        if (m_kind == Edge) {
            painter->setPen(QPen(color, 2.0, Qt::SolidLine, Qt::RoundCap));
            painter->drawLine(front[0], front[1]);
        }
        if (m_kind == Point) {
            painter->setPen(Qt::NoPen);
            painter->setBrush(color);
            for (const QPointF& p : {front[0], front[1], front[2], front[3], back[0], back[1], back[2]})
                painter->drawEllipse(p, 1.6, 1.6);
        }
        painter->restore();
    }

private:
    Kind m_kind;
};

} // namespace

QIcon icon(Kind kind)
{
    return QIcon(new Engine(kind));
}

} // namespace elementicon
