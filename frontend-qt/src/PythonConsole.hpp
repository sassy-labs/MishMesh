#pragma once

#include <QJsonArray>
#include <QStringList>
#include <QWidget>

class QFrame;
class QLabel;
class QLineEdit;
class QListWidget;
class QPlainTextEdit;

// The embedded interpreter's console: one line of input at a time, run in the console namespace
// (`doc` is the app's document, `mishmesh` is imported), with its output, value or traceback below.
// Tab, or typing a dot, suggests completions of the name being typed (the console's names,
// attributes, keywords and built-ins), each with its signature and its documentation's first
// paragraph; Tab or Return takes one, Escape closes them.
class PythonConsole final : public QWidget
{
    Q_OBJECT

public:
    explicit PythonConsole(QWidget* parent = nullptr);

    // Shows text that didn't come from input (startup scripts' errors, say).
    void print(const QString& text);
    // Types `input` and shows its completions, for screenshots.
    void suggestForScreenshot(const QString& input);

signals:
    // Input ran; it may have changed the document or registered commands.
    void ran();

protected:
    bool eventFilter(QObject* watched, QEvent* event) override;
    void resizeEvent(QResizeEvent* event) override;

private:
    void run();
    // Asks for completions of the input up to the cursor; shows them, or with `insertOnly` and
    // a single one, takes it at once.
    void suggest(bool insertOnly);
    void accept();
    void hideSuggestions();
    void showDoc();
    void placeSuggestions();

    QPlainTextEdit* m_output;
    QLineEdit* m_input;
    QStringList m_history;
    // Position while stepping through the history with the arrow keys; size() means "new input".
    qsizetype m_historyAt = 0;
    // The suggestions: their list and the chosen one's documentation, over the output.
    QFrame* m_popup;
    QListWidget* m_list;
    QLabel* m_doc;
    QJsonArray m_items;
    // Where the completed name starts in the input.
    int m_start = 0;
};
