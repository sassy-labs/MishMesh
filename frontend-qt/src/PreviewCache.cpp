#include "PreviewCache.hpp"

#include "DocumentController.hpp"

#include <QGuiApplication>
#include <QImage>
#include <QPainter>
#include <QPainterPath>
#include <QPixmap>
#include <QTimer>

namespace {

// How long after the last edit previews are rendered again.
constexpr int SettleMs = 400;

QString key(const QString& table, quint64 row)
{
    return table + u':' + QString::number(row);
}

// Rendered pixels as an icon with rounded corners, like Finder's thumbnails.
QIcon roundedIcon(const rust::Vec<uint8_t>& pixels, int size, qreal ratio)
{
    const QImage image(pixels.data(), size, size, size * 4, QImage::Format_RGBA8888);
    QPixmap pixmap(size, size);
    pixmap.fill(Qt::transparent);
    {
        QPainter painter(&pixmap);
        painter.setRenderHint(QPainter::Antialiasing);
        QPainterPath clip;
        clip.addRoundedRect(QRectF(0, 0, size, size), size * 0.1, size * 0.1);
        painter.setClipPath(clip);
        painter.drawImage(0, 0, image);
    }
    pixmap.setDevicePixelRatio(ratio);
    return QIcon(pixmap);
}

} // namespace

PreviewCache::PreviewCache(DocumentController& controller, const mishmesh::Gpu* gpu, QObject* parent)
    : QObject(parent)
    , m_controller(controller)
    , m_gpu(gpu)
    , m_timer(new QTimer(this))
{
    m_timer->setSingleShot(true);
    connect(m_timer, &QTimer::timeout, this, &PreviewCache::renderNext);
    connect(&m_controller, &DocumentController::changed, this, [this](bool document, bool, bool, bool) {
        if (!document)
            return;
        // Any edit may change how an asset looks (a texture's image, say). The panels ask again
        // for what they show, after this.
        for (auto it = m_icons.cbegin(); it != m_icons.cend(); ++it)
            m_stale.insert(it.key());
        m_wanted.clear();
        m_timer->stop();
    });
    connect(&m_controller, &DocumentController::documentReplaced, this, [this] {
        m_icons.clear();
        m_stale.clear();
        m_wanted.clear();
    });
}

bool PreviewCache::previewable(const QString& table)
{
    return mishmesh::previewable(mishmesh::utf8(table));
}

QIcon PreviewCache::icon(const QString& table, quint64 row)
{
    if (!m_gpu || !previewable(table))
        return {};
    const QString at = key(table, row);
    const auto found = m_icons.constFind(at);
    if ((found == m_icons.cend() || m_stale.contains(at)) && !m_wanted.contains(at)) {
        m_wanted.append(at);
        schedule();
    }
    return found == m_icons.cend() ? QIcon() : *found;
}

void PreviewCache::schedule()
{
    if (m_timer->isActive())
        return;
    // Missing previews right away; out-of-date ones once the edits settle.
    const bool missing = std::any_of(m_wanted.cbegin(), m_wanted.cend(),
                                     [this](const QString& at) { return !m_icons.contains(at); });
    m_timer->start(missing ? 0 : SettleMs);
}

void PreviewCache::renderNext()
{
    if (m_wanted.isEmpty())
        return;
    // The first one asked for that's missing, else the first out-of-date one.
    qsizetype index = 0;
    for (qsizetype i = 0; i < m_wanted.size(); ++i) {
        if (!m_icons.contains(m_wanted[i])) {
            index = i;
            break;
        }
    }
    const QString at = m_wanted.takeAt(index);
    const qsizetype colon = at.lastIndexOf(u':');
    const QString table = at.left(colon);
    const quint64 row = at.mid(colon + 1).toULongLong();

    const qreal ratio = qApp->devicePixelRatio();
    const int size = int(Size * ratio);
    const rust::Vec<uint8_t> pixels = m_gpu->render_preview(m_controller.document(), mishmesh::utf8(table), row, uint32_t(size));
    m_stale.remove(at);
    // An empty icon when there's none after all (the row went away), so it isn't asked for again.
    const QIcon icon = pixels.size() == size_t(size) * size_t(size) * 4 ? roundedIcon(pixels, size, ratio) : QIcon();
    m_icons.insert(at, icon);
    if (!icon.isNull())
        emit ready(table, row, icon);
    // The next one after pending events, so the UI keeps responding.
    if (!m_wanted.isEmpty())
        m_timer->start(0);
}
