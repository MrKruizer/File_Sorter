Sorter OCR package — Tesseract 5.4.0.20240606 (Windows x64, rus + eng)

Это необязательный переносимый OCR-пакет для Sorter. Он не входит в
основной исполняемый файл и не изменяет PATH, реестр или системные
каталоги. Внутри нет установщика: скопируйте папку ocr целиком.

Состав:
  tesseract.exe                 Tesseract OCR 5.4.0.20240606
  *.dll                         минимальный набор DLL (рекурсивные зависимости)
  tessdata/eng.traineddata      tessdata_fast, английский язык
  tessdata/rus.traineddata      tessdata_fast, русский язык
  licenses/                     тексты лицензий и уведомления компонентов
  NOTICE.txt                    перечень компонентов, источников и изменений
  manifest.json                 версия, размеры и SHA-256 всех файлов пакета

Как подключить
--------------
Портативная версия Sorter (sorter.portable рядом с sorter.exe):
  положите папку ocr рядом с sorter.exe, чтобы получилось:
    <папка Sorter>\sorter.exe
    <папка Sorter>\ocr\tesseract.exe
    <папка Sorter>\ocr\tessdata\eng.traineddata
    <папка Sorter>\ocr\tessdata\rus.traineddata
  Отдельный архив Sorter-OCR-5.4.0-windows-x64.zip уже содержит папку ocr
  верхнего уровня — распакуйте его рядом с sorter.exe.

Установленная версия:
  установщик Sorter ставит компонент «OCR (Tesseract 5.4.0, rus+eng)» в
  <каталог установки>\ocr по умолчанию. Его можно снять на странице
  выбора компонентов в мастере установки. При обновлении/удалении Sorter
  удаляется только установленная папка ocr; пользовательские данные не
  затрагиваются.

Как Sorter находит Tesseract
----------------------------
OcrTool::detect() сначала проверяет <каталог exe>\ocr\tesseract.exe
(на Linux — <каталог exe>/ocr/tesseract), затем PATH и стандартные
каталоги Windows. Если пакета нет, используется установленный в системе
Tesseract, если он есть; если нет ни одного — OCR-опции отключены с
пояснением.

Изменения в бинарниках и лицензии
---------------------------------
У tesseract.exe и всех DLL удалены debug-секции (GNU strip 2.28
--strip-debug); исполняемый код не изменялся. Сторонние компоненты
распространяются под Apache-2.0, BSD, MIT, CC0, zlib, bzip2, PNG,
libtiff, 0BSD, GPL-2.0+/GPL-3.0+ с GCC Runtime Library Exception и
LGPL-2.1+ (libiconv). Полный перечень с источниками — в NOTICE.txt,
тексты — в licenses/. Исходники GPL/LGPL-компонентов доступны по
указанным в NOTICE.txt адресам; SHA-256 исходных файлов Tesseract
зафиксированы в source.sha256 (в репозитории Sorter).

Пакет не подписан; сетевые запросы не выполняются.
