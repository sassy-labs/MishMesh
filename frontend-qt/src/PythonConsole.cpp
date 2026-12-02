#include "PythonConsole.hpp"

#include "InspectorStyle.hpp"
#include "core/MishMesh.hpp"

#include <QFontDatabase>
#include <QFrame>
#include <QJsonDocument>
#include <QJsonObject>
#include <QKeyEvent>
#include <QLabel>
#include <QLineEdit>
#include <QListWidget>
#include <QPlainTextEdit>
#include <QVBoxLayout>

namespace {

// Rows the suggestion list shows before it scrolls.
constexpr int VisibleRows = 8;

// A kind's symbol in the list.
QIcon kindIcon(const QString& kind)
{
    if (kind == QLatin1String("module"))
        return inspectorstyle::symbol(QStringLiteral("shippingbox"));
    if (kind == QLatin1String("class"))
        return inspectorstyle::symbol(QStringLiteral("c.square"));
    if (kind == QLatin1String("function"))
        return inspectorstyle::symbol(QStringLiteral("f.square"));
    if (kind == QLatin1String("method"))
        return inspectorstyle::symbol(QStringLiteral("m.square"));
    if (kind == QLatin1String("property"))
        return inspectorstyle::symbol(QStringLiteral("p.square"));
    if (kind == QLatin1String("keyword"))
        return inspectorstyle::symbol(QStringLiteral("k.square"));
    return inspectorstyle::symbol(QStringLiteral("v.square"));
}

bool callable(const QString& kind)
{
    return kind == QLatin1String("function") || kind == QLatin1String("method") || kind == QLatin1String("class");
}

} // namespace

PythonConsole::PythonConsole(QWidget* parent)
    : QWidget(parent)
    , m_output(new QPlainTextEdit(this))
    , m_input(new QLineEdit(this))
    , m_popup(new QFrame(this))
    , m_list(new QListWidget(m_popup))
    , m_doc(new QLabel(m_popup))
{
    const QFont mono = QFontDatabase::systemFont(QFontDatabase::FixedFont);
    m_output->setReadOnly(true);
    m_output->setFont(mono);
    m_output->setMaximumBlockCount(5000);
    m_input->setFont(mono);
    m_input->setPlaceholderText(tr("Python: doc is the open document (Tab completes)"));
    m_input->installEventFilter(this);
    connect(m_input, &QLineEdit::returnPressed, this, &PythonConsole::run);
    // Suggestions follow the typing once shown; a dot after a name brings them up.
    connect(m_input, &QLineEdit::textEdited, this, [this](const QString& text) {
        const int cursor = m_input->cursorPosition();
        if (m_popup->isVisible())
            suggest(false);
        else if (cursor > 1 && text.at(cursor - 1) == u'.' && (text.at(cursor - 2).isLetterOrNumber() || text.at(cursor - 2) == u'_'))
            suggest(false);
    });

    m_popup->setFrameShape(QFrame::StyledPanel);
    m_popup->setAutoFillBackground(true);
    m_popup->hide();
    auto* popupLayout = new QVBoxLayout(m_popup);
    popupLayout->setContentsMargins(1, 1, 1, 1);
    popupLayout->setSpacing(0);
    m_list->setFont(mono);
    m_list->setFrameShape(QFrame::NoFrame);
    m_list->setUniformItemSizes(true);
    m_list->setFocusPolicy(Qt::NoFocus);
    m_list->setIconSize(QSize(14, 14));
    m_doc->setWordWrap(true);
    m_doc->setContentsMargins(8, 6, 8, 6);
    m_doc->setForegroundRole(QPalette::PlaceholderText);
    m_doc->setTextFormat(Qt::PlainText);
    popupLayout->addWidget(m_list, 1);
    popupLayout->addWidget(m_doc);
    connect(m_list, &QListWidget::currentRowChanged, this, &PythonConsole::showDoc);
    connect(m_list, &QListWidget::itemClicked, this, [this] { accept(); });

    auto* layout = new QVBoxLayout(this);
    layout->setContentsMargins(0, 0, 0, 0);
    layout->setSpacing(2);
    layout->addWidget(m_output);
    layout->addWidget(m_input);
}

void PythonConsole::print(const QString& text)
{
    m_output->appendPlainText(text.endsWith(u'\n') ? text.chopped(1) : text);
}

void PythonConsole::suggestForScreenshot(const QString& input)
{
    m_input->setText(input);
    m_input->setFocus();
    suggest(false);
}

void PythonConsole::run()
{
    hideSuggestions();
    const QString source = m_input->text();
    if (source.trimmed().isEmpty())
        return;
    m_input->clear();
    if (m_history.isEmpty() || m_history.last() != source)
        m_history << source;
    m_historyAt = m_history.size();
    print(QStringLiteral(">>> ") + source);
    const QString output = mishmesh::toQString(mishmesh::python_run(mishmesh::utf8(source)));
    if (!output.isEmpty())
        print(output);
    emit ran();
}

void PythonConsole::suggest(bool insertOnly)
{
    const QString line = m_input->text().left(m_input->cursorPosition());
    const QJsonObject result =
        QJsonDocument::fromJson(mishmesh::toQString(mishmesh::python_complete(mishmesh::utf8(line))).toUtf8()).object();
    m_items = result[QStringLiteral("items")].toArray();
    m_start = result[QStringLiteral("start")].toInt();
    if (m_items.isEmpty()) {
        hideSuggestions();
        return;
    }
    if (insertOnly && m_items.size() == 1) {
        m_list->clear();
        m_list->addItem(QString());
        m_list->setCurrentRow(0);
        accept();
        return;
    }
    m_list->clear();
    for (const QJsonValue& value : std::as_const(m_items)) {
        const QJsonObject item = value.toObject();
        // The last part of a dotted name, with its signature.
        const QString name = item[QStringLiteral("text")].toString().section(u'.', -1);
        auto* row = new QListWidgetItem(kindIcon(item[QStringLiteral("kind")].toString()),
                                        name + item[QStringLiteral("signature")].toString(), m_list);
        row->setToolTip(item[QStringLiteral("kind")].toString());
    }
    m_list->setCurrentRow(0);
    placeSuggestions();
    m_popup->show();
    m_popup->raise();
}

void PythonConsole::showDoc()
{
    const int row = m_list->currentRow();
    if (row < 0 || row >= m_items.size()) {
        m_doc->hide();
        return;
    }
    const QJsonObject item = m_items.at(row).toObject();
    const QString kind = item[QStringLiteral("kind")].toString();
    const QString doc = item[QStringLiteral("doc")].toString();
    m_doc->setText(doc.isEmpty() ? kind : QStringLiteral("%1 — %2").arg(kind, doc));
    m_doc->show();
    placeSuggestions();
}

void PythonConsole::placeSuggestions()
{
    // Above the input, starting under the name being completed, within the console.
    const QFontMetrics metrics(m_input->font());
    const int rows = std::min<int>(VisibleRows, m_list->count());
    const int rowHeight = std::max(m_list->sizeHintForRow(0), metrics.height() + 4);
    const int width = std::min(this->width(), std::max(360, this->width() / 2));
    m_doc->setFixedWidth(width - 2);
    const int docHeight = m_doc->isVisible() ? m_doc->heightForWidth(width - 2) : 0;
    const int height = std::min(m_input->y() - 2, rows * rowHeight + 4 + docHeight);
    const QString before = m_input->text().left(m_start);
    int x = m_input->x() + 6 + metrics.horizontalAdvance(before);
    x = std::clamp(x, 0, std::max(0, this->width() - width));
    m_popup->setGeometry(x, m_input->y() - height - 2, width, height);
}

void PythonConsole::accept()
{
    const int row = m_list->currentRow();
    if (row < 0 || row >= m_items.size()) {
        hideSuggestions();
        return;
    }
    const QJsonObject item = m_items.at(row).toObject();
    QString completion = item[QStringLiteral("text")].toString();
    if (callable(item[QStringLiteral("kind")].toString()))
        completion += u'(';
    const QString text = m_input->text();
    const int cursor = m_input->cursorPosition();
    m_input->setText(text.left(m_start) + completion + text.mid(cursor));
    m_input->setCursorPosition(m_start + int(completion.size()));
    hideSuggestions();
}

void PythonConsole::hideSuggestions()
{
    m_popup->hide();
    m_items = {};
}

void PythonConsole::resizeEvent(QResizeEvent* event)
{
    QWidget::resizeEvent(event);
    if (m_popup->isVisible())
        placeSuggestions();
}

bool PythonConsole::eventFilter(QObject* watched, QEvent* event)
{
    if (watched != m_input)
        return QWidget::eventFilter(watched, event);
    // Tab completes here rather than moving the focus.
    if (event->type() == QEvent::ShortcutOverride || event->type() == QEvent::KeyPress) {
        auto* keyEvent = static_cast<QKeyEvent*>(event);
        const int key = keyEvent->key();
        const bool shown = m_popup->isVisible();
        const bool handled = key == Qt::Key_Tab || (shown && (key == Qt::Key_Escape || key == Qt::Key_Return
                                                             || key == Qt::Key_Enter || key == Qt::Key_Up
                                                             || key == Qt::Key_Down));
        if (event->type() == QEvent::ShortcutOverride) {
            if (handled)
                event->accept();
            return false;
        }
        if (key == Qt::Key_Tab) {
            if (shown)
                accept();
            else
                suggest(true);
            return true;
        }
        if (shown) {
            switch (key) {
            case Qt::Key_Escape:
                hideSuggestions();
                return true;
            case Qt::Key_Return:
            case Qt::Key_Enter:
                accept();
                return true;
            case Qt::Key_Up:
            case Qt::Key_Down: {
                const int count = m_list->count();
                const int step = key == Qt::Key_Up ? -1 : 1;
                m_list->setCurrentRow((m_list->currentRow() + step + count) % count);
                return true;
            }
            default:
                break;
            }
        }
        // Up and Down step through earlier input.
        if ((key == Qt::Key_Up || key == Qt::Key_Down) && !m_history.isEmpty()) {
            m_historyAt = std::clamp<qsizetype>(m_historyAt + (key == Qt::Key_Up ? -1 : 1), 0, m_history.size());
            m_input->setText(m_historyAt < m_history.size() ? m_history.at(m_historyAt) : QString());
            return true;
        }
    }
    if (event->type() == QEvent::FocusOut)
        hideSuggestions();
    return QWidget::eventFilter(watched, event);
}
