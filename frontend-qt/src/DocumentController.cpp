#include "DocumentController.hpp"

#include <QCursor>
#include <QGuiApplication>
#include <QJsonDocument>

#include <string>
#include <vector>

namespace {

std::string utf8(const QString& text)
{
    return text.toStdString();
}

} // namespace

DocumentController::DocumentController(QObject* parent)
    : QObject(parent)
    , m_document(mishmesh::new_document())
{
    m_taskTimer.setInterval(100);
    connect(&m_taskTimer, &QTimer::timeout, this, &DocumentController::pollTask);
}

void DocumentController::newDocument()
{
    endInteraction();
    dropTask();
    m_document = mishmesh::new_document();
    m_path.clear();
    m_documentId = QUuid::createUuid().toString(QUuid::WithoutBraces);
    emit documentReplaced();
}

bool DocumentController::open(const QString& path)
{
    try {
        auto document = mishmesh::open_document(utf8(path));
        endInteraction();
        dropTask();
        m_document = std::move(document);
        m_path = path;
        m_documentId = QUuid::createUuid().toString(QUuid::WithoutBraces);
        emit documentReplaced();
        return true;
    } catch (const rust::Error& e) {
        emit error(tr("Could not open %1:\n%2").arg(path, QString::fromUtf8(e.what())));
        return false;
    }
}

bool DocumentController::save(const QString& path)
{
    try {
        m_document->save(utf8(path));
        m_path = path;
        emit changed(false, false, false, false);
        return true;
    } catch (const rust::Error& e) {
        emit error(tr("Could not save %1:\n%2").arg(path, QString::fromUtf8(e.what())));
        return false;
    }
}

bool DocumentController::exportTo(const QString& path, const mishmesh::ExportSettings& settings)
{
    // Encoding KTX2 textures takes a while, on this thread for now.
    QGuiApplication::setOverrideCursor(Qt::WaitCursor);
    try {
        m_document->export_to(utf8(path), settings);
        QGuiApplication::restoreOverrideCursor();
        return true;
    } catch (const rust::Error& e) {
        QGuiApplication::restoreOverrideCursor();
        emit error(tr("Could not export %1:\n%2").arg(path, QString::fromUtf8(e.what())));
        return false;
    }
}

bool DocumentController::run(const QString& id, const QJsonObject& args)
{
    const QByteArray json = QJsonDocument(args).toJson(QJsonDocument::Compact);
    bool ok = true;
    try {
        m_document->run(utf8(id), std::string(json.constData(), static_cast<size_t>(json.size())));
    } catch (const rust::Error& e) {
        emit error(QString::fromUtf8(e.what()));
        ok = false;
    }
    sync();
    return ok;
}

void DocumentController::select(const QList<quint64>& nodes, SelectMode mode)
{
    const std::vector<uint64_t> ids(nodes.begin(), nodes.end());
    m_document->select(rust::Slice<const uint64_t>(ids.data(), ids.size()), static_cast<uint8_t>(mode));
    sync();
}

void DocumentController::undo()
{
    endInteraction();
    m_document->undo();
    sync();
}

void DocumentController::redo()
{
    endInteraction();
    m_document->redo();
    sync();
}

void DocumentController::beginInteraction(const QString& label)
{
    if (m_interacting)
        return;
    m_document->begin_interaction(utf8(label));
    m_interacting = true;
}

void DocumentController::endInteraction()
{
    if (!m_interacting)
        return;
    m_document->end_interaction();
    m_interacting = false;
    emit changed(false, false, false, false);
}

void DocumentController::sync()
{
    const mishmesh::Changes changes = m_document->update();
    // After update: the Python subscribers it calls may have committed more, already reported.
    m_revision = m_document->revision();
    if (changes.document || changes.outliner || changes.selection || changes.pose)
        emit changed(changes.document, changes.outliner, changes.selection, changes.pose);
    if (changes.interactivity)
        emit interactivityAffected();
    // A modal tool ending commits nothing, yet makes its result the last operation (ADR-0049).
    std::string last(m_document->last_operation());
    if (last != m_lastOperation) {
        m_lastOperation = std::move(last);
        emit lastOperationChanged();
    }
}

bool DocumentController::startTask(rust::Box<mishmesh::Task> task)
{
    if (m_task)
        return false;
    m_task.emplace(std::move(task));
    m_taskTimer.start();
    emit taskChanged();
    return true;
}

void DocumentController::cancelTask()
{
    if (m_task)
        (*m_task)->cancel();
}

QString DocumentController::taskLabel() const
{
    return m_task ? mishmesh::toQString((*m_task)->label()) : QString();
}

double DocumentController::taskProgress() const
{
    return m_task ? (*m_task)->progress() : 0.0;
}

void DocumentController::pollTask()
{
    if (!m_task) {
        m_taskTimer.stop();
        return;
    }
    // Not into the middle of a drag: its edits undo as one step of their own.
    if (!(*m_task)->finished() || m_interacting) {
        emit taskChanged();
        return;
    }
    m_taskTimer.stop();
    rust::Box<mishmesh::Task> task = std::move(*m_task);
    m_task.reset();
    const QString label = mishmesh::toQString(task->label());
    bool applied = false;
    QString failure;
    try {
        applied = task->finish(*m_document);
    } catch (const rust::Error& e) {
        failure = QString::fromUtf8(e.what());
    }
    sync();
    emit taskEnded(applied ? mishmesh::toQString(task->outcome()) : label, applied, failure);
    if (!failure.isEmpty())
        emit error(failure);
}

void DocumentController::dropTask()
{
    if (!m_task)
        return;
    m_taskTimer.stop();
    const QString label = taskLabel();
    // Dropping it cancels it and waits for its thread, a moment at most.
    m_task.reset();
    emit taskEnded(label, false, QString());
}
